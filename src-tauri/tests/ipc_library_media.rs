//! Boundary tests for the library media URI scheme (T U.17b /
//! FR-LB-12-A1): the lane the detail panel's `<video>` reads a library
//! file through.
//!
//! The scheme's handler ([`serve`]) is a plain function of the request,
//! the store and the requesting webview's label, so every rule the module
//! docs list is pinned here without a WebView — against a real
//! `LibraryStore` over a temp library root:
//!
//! * **Request origin** — a request from any webview but `main` is
//!   refused before its path is looked at (the login and bridge windows
//!   load remote pages and must never read library files).
//! * **INV-LIB-02** — only a root-relative path resolves: a `..`
//!   escape, an absolute path, and a directory junction / symlink that
//!   leads out of the library are all refused, and the file outside the
//!   root never yields a byte.
//! * **Video only, by the file actually opened** — covers, metadata
//!   and audio inside the library are not served by this lane, and
//!   neither is any Windows spelling that would resolve to one of them
//!   (an alternate data stream, a NUL byte, a device name).
//! * **Bounded work** — a bounded range returns only the bytes it asked
//!   for; a request past the in-flight limit is refused without being
//!   read; a panicking worker is answered instead of left pending; every
//!   body carries its own length.
//! * **Range** (FR-LB-12-A1's seek) — no `Range` answers a small file
//!   whole; a range answers `206` with exactly its bytes and the matching
//!   `Content-Range`; an open-ended range is cut at one response window;
//!   a range past the end is `416`; a file over the whole-file limit is
//!   never answered whole.
//! * **No CORS** — no response ever carries an `Access-Control-*`
//!   header.
//!
//! On Windows the path-form cases run against the real filesystem
//! semantics (alternate data streams, device names); elsewhere they
//! reduce to the forms every platform shares.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::ui::library_media::{
    guarded, serve, serve_admitted, MAX_IN_FLIGHT_REQUESTS, RESPONSE_WINDOW_BYTES,
    WHOLE_FILE_MAX_BYTES,
};
use std::borrow::Cow;

use tauri::http::header::{HeaderMap, HeaderName};
use tauri::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use tokio::sync::Semaphore;

/// The library media body type the handler answers.
type Body = Cow<'static, [u8]>;

/// Unique temp directory guard (the sibling suites' pattern).
struct TempRoot {
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-lib-media-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&base).expect("create the scratch directory");
        Self { base }
    }

    /// The library root (inside the scratch directory).
    fn root(&self) -> PathBuf {
        let root = self.base.join("collections");
        fs::create_dir_all(&root).expect("create the library root");
        root
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        // A junction / symlink inside the root is removed as a link
        // first, so the recursive removal never follows it.
        let _ = fs::remove_dir(self.base.join("collections").join("link"));
        let _ = fs::remove_dir_all(&self.base);
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The small video's bytes (ten, so ranges are easy to spell).
const SMALL: &[u8] = b"0123456789";

/// Writes one file under `root` and returns it as a registration file.
fn place(root: &Path, relative: &str, bytes: &[u8]) -> RegisterFile {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
    RegisterFile {
        size: bytes.len() as u64,
        path,
    }
}

/// Reserves a file of `length` sparse bytes (zeros) and returns it as a
/// registration file.
fn reserve(root: &Path, relative: &str, length: u64) -> RegisterFile {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    let file = fs::File::create(&path).unwrap();
    file.set_len(length).unwrap();
    RegisterFile { size: length, path }
}

/// Registers every placed file as one video entry.
fn register_all(store: &LibraryStore, files: Vec<RegisterFile>) {
    store
        .register_work(&RegisterInput {
            platform: "douyin".to_owned(),
            work_id: "w0".to_owned(),
            author_name: "阿澈".to_owned(),
            author_id: Some("a-1".to_owned()),
            title: Some("旅行日记".to_owned()),
            description: None,
            published_at: Some(1_700_000_000),
            media_type: WorkKind::Video,
            mode: Some(ListMode::Post),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files,
        })
        .expect("the fixture registers");
}

/// The store under test: a small video, a video one window plus a
/// hundred bytes long, a video over the whole-file limit, a video with an
/// uppercase extension, and — so the "video only" rule has something to
/// refuse — a cover, a metadata file, an audio file and a text file
/// inside the library.
fn store_with_media(label: &str) -> (LibraryStore, TempRoot) {
    let tmp = TempRoot::new(label);
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    let files = vec![
        place(&root, "douyin/a-1/post/w0/w0.mp4", SMALL),
        place(
            &root,
            "douyin/a-1/post/w0/big.mp4",
            &(0..RESPONSE_WINDOW_BYTES as usize + 100)
                .map(|index| (index % 251) as u8)
                .collect::<Vec<u8>>(),
        ),
        reserve(
            &root,
            "douyin/a-1/post/w0/huge.mp4",
            WHOLE_FILE_MAX_BYTES + 1,
        ),
        place(&root, "douyin/a-1/post/w0/w0_cover.jpg", b"cover bytes"),
        place(&root, "douyin/a-1/post/w0/w0_data.json", b"{}"),
        place(&root, "douyin/a-1/post/w0/w0_music.mp3", b"audio bytes"),
        place(&root, "douyin/a-1/post/w0/notes.txt", b"plain notes"),
        place(&root, "douyin/a-1/post/w0/clip.MP4", b"uppercase clip"),
    ];
    register_all(&store, files);
    (store, tmp)
}

/// Percent-encodes every byte but the unreserved ones — what the
/// renderer's `encodeURIComponent` leaves, so `path` travels as one
/// opaque segment whatever it contains.
fn escape(path: &str) -> String {
    path.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// A `GET` for the root-relative `path`, the way the renderer addresses
/// it: the leading `/` of the URI path, then the escaped path.
fn get(path: &str) -> Request<Vec<u8>> {
    Request::builder()
        .method(Method::GET)
        .uri(format!(
            "library-media://library-media.localhost/{}",
            escape(path)
        ))
        .body(Vec::new())
        .expect("the request builds")
}

/// A `GET` whose path is given already escaped — for requests that
/// are not the renderer's own spelling (a backslash, a colon, a device
/// path), which must still be judged by what they resolve to.
fn get_escaped(escaped: &str) -> Request<Vec<u8>> {
    Request::builder()
        .method(Method::GET)
        .uri(format!("library-media://library-media.localhost/{escaped}"))
        .body(Vec::new())
        .expect("the request builds")
}

/// The same request with a `Range` header.
fn with_range(mut request: Request<Vec<u8>>, value: &str) -> Request<Vec<u8>> {
    request.headers_mut().insert(
        header::RANGE,
        HeaderValue::from_str(value).expect("a valid header value"),
    );
    request
}

/// The same request with another method.
fn with_method(mut request: Request<Vec<u8>>, method: Method) -> Request<Vec<u8>> {
    *request.method_mut() = method;
    request
}

/// A header's value as text.
fn text_of(response: &Response<Body>, name: &HeaderName) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// The bytes of `file` from `start` to the end, read with std — the
/// expected body of an open-ended range.
fn tail_of(path: &Path, start: u64) -> Vec<u8> {
    let mut file = fs::File::open(path).unwrap();
    file.seek(SeekFrom::Start(start)).unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    bytes
}

/// Links `link` to `target` without a copy: a directory junction on
/// Windows (no privilege needed), a symlink elsewhere.
fn link_directory(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("cmd starts");
        assert!(
            output.status.success(),
            "mklink /J must succeed for the junction test: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).expect("the directory symlink builds");
    }
}

// ---------------------------------------------------------------------------
// Request origin — only the main webview
// ---------------------------------------------------------------------------

#[test]
fn a_request_from_another_webview_is_refused() {
    let (store, _tmp) = store_with_media("origin");

    // The same request that the main window will be served below.
    for label in ["login", "bridge", "", "Main"] {
        let response = serve(&get("douyin/a-1/post/w0/w0.mp4"), &store, label);
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "label {label:?}");
        assert!(
            response.body().is_empty(),
            "label {label:?}: no bytes leave"
        );
    }

    let response = serve(&get("douyin/a-1/post/w0/w0.mp4"), &store, "main");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body().as_ref(), SMALL);
}

// ---------------------------------------------------------------------------
// INV-LIB-02 — only a root-relative path inside the library
// ---------------------------------------------------------------------------

#[test]
fn a_parent_escape_and_an_absolute_path_are_refused() {
    let (store, tmp) = store_with_media("escape");
    // A video that exists OUTSIDE the library root.
    let outside = tmp.base.join("outside.mp4");
    fs::write(&outside, b"outside video").unwrap();

    let absolute = outside.display().to_string().replace('\\', "/");
    assert!(
        absolute.contains(':'),
        "the outside file has an absolute path: {absolute}"
    );
    let attempts = [
        "../outside.mp4".to_owned(),
        "douyin/a-1/post/w0/../../../../outside.mp4".to_owned(),
        // The absolute path of the outside file, plain.
        absolute.clone(),
    ];
    for path in attempts {
        let response = serve(&get(&path), &store, "main");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path:?}");
        assert!(
            response.body().is_empty(),
            "{path:?}: the outside file never yields a byte"
        );
    }
    // The absolute path escaped once, as one opaque segment — exactly
    // what the renderer's escaping would produce for it. Decoded, it is
    // still an absolute path and is still refused.
    let response = serve(&get_escaped(&escape(&absolute)), &store, "main");
    assert_eq!(response.status(), StatusCode::NOT_FOUND, "{absolute:?}");
    assert!(
        response.body().is_empty(),
        "the outside file never yields a byte"
    );
}

#[test]
fn a_junction_out_of_the_library_is_refused() {
    // A directory link inside the library that leads to a directory
    // outside it: the plain path resolves (the file is reachable through
    // the link), the canonical path does not — the guard refuses.
    let (store, tmp) = store_with_media("junction");
    let outside = tmp.base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.mp4"), b"secret video").unwrap();
    link_directory(&tmp.root().join("link"), &outside);
    assert!(
        tmp.root().join("link").join("secret.mp4").is_file(),
        "the link must reach the outside file for this test to mean anything"
    );

    let response = serve(&get("link/secret.mp4"), &store, "main");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        response.body().is_empty(),
        "no byte of the outside file is served"
    );
}

#[test]
fn a_missing_video_is_refused() {
    let (store, _tmp) = store_with_media("missing");
    let response = serve(&get("douyin/a-1/post/w0/gone.mp4"), &store, "main");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(response.body().is_empty());
}

// ---------------------------------------------------------------------------
// Video only — nothing else in the library is served
// ---------------------------------------------------------------------------

#[test]
fn only_video_containers_are_served() {
    let (store, _tmp) = store_with_media("video-only");
    for path in [
        "douyin/a-1/post/w0/w0_cover.jpg",
        "douyin/a-1/post/w0/w0_data.json",
        "douyin/a-1/post/w0/w0_music.mp3",
    ] {
        let response = serve(&get(path), &store, "main");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path:?}");
        assert!(response.body().is_empty(), "{path:?}: no bytes leave");
    }
    assert_eq!(
        serve(&get("douyin/a-1/post/w0"), &store, "main").status(),
        StatusCode::NOT_FOUND
    );
}

// ---------------------------------------------------------------------------
// Range — the seek behind FR-LB-12-A1
// ---------------------------------------------------------------------------

#[test]
fn a_request_without_range_gets_a_small_video_whole() {
    let (store, _tmp) = store_with_media("whole");
    let response = serve(&get("douyin/a-1/post/w0/w0.mp4"), &store, "main");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body().as_ref(), SMALL);
    assert_eq!(
        text_of(&response, &header::CONTENT_TYPE).as_deref(),
        Some("video/mp4")
    );
    assert_eq!(
        text_of(&response, &header::CONTENT_LENGTH).as_deref(),
        Some("10")
    );
    assert_eq!(
        text_of(&response, &header::ACCEPT_RANGES).as_deref(),
        Some("bytes")
    );
    assert!(text_of(&response, &header::CONTENT_RANGE).is_none());
}

#[test]
fn a_range_gets_exactly_its_bytes_and_the_matching_content_range() {
    let (store, _tmp) = store_with_media("range");
    let response = serve(
        &with_range(get("douyin/a-1/post/w0/w0.mp4"), "bytes=4-9"),
        &store,
        "main",
    );

    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.body().as_ref(), &SMALL[4..=9]);
    assert_eq!(
        text_of(&response, &header::CONTENT_RANGE).as_deref(),
        Some("bytes 4-9/10")
    );
    assert_eq!(
        text_of(&response, &header::CONTENT_LENGTH).as_deref(),
        Some("6")
    );
    assert_eq!(
        text_of(&response, &header::CONTENT_TYPE).as_deref(),
        Some("video/mp4")
    );
}

#[test]
fn an_open_ended_range_is_cut_at_one_response_window() {
    let (store, tmp) = store_with_media("window");
    let path = tmp.root().join("douyin/a-1/post/w0/big.mp4");
    let length = RESPONSE_WINDOW_BYTES + 100;

    // From the start: one window, and the header says so.
    let first = serve(
        &with_range(get("douyin/a-1/post/w0/big.mp4"), "bytes=0-"),
        &store,
        "main",
    );
    assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(first.body().len() as u64, RESPONSE_WINDOW_BYTES);
    assert_eq!(
        text_of(&first, &header::CONTENT_RANGE).as_deref(),
        Some(format!("bytes 0-{}/{length}", RESPONSE_WINDOW_BYTES - 1).as_str())
    );
    assert_eq!(
        first.body().as_ref(),
        &tail_of(&path, 0)[..RESPONSE_WINDOW_BYTES as usize]
    );

    // The next window starts where the first ended.
    let next = serve(
        &with_range(
            get("douyin/a-1/post/w0/big.mp4"),
            &format!("bytes={RESPONSE_WINDOW_BYTES}-"),
        ),
        &store,
        "main",
    );
    assert_eq!(next.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(next.body().len() as u64, 100, "what is left of the file");
    assert_eq!(
        text_of(&next, &header::CONTENT_RANGE).as_deref(),
        Some(format!("bytes {RESPONSE_WINDOW_BYTES}-{}/{length}", length - 1).as_str())
    );
    assert_eq!(next.body().as_ref(), &tail_of(&path, RESPONSE_WINDOW_BYTES));

    // A bounded range that overruns the window is cut at the window too.
    let cut = serve(
        &with_range(get("douyin/a-1/post/w0/big.mp4"), "bytes=10-99999999"),
        &store,
        "main",
    );
    assert_eq!(cut.body().len() as u64, RESPONSE_WINDOW_BYTES);
    assert_eq!(
        text_of(&cut, &header::CONTENT_RANGE).as_deref(),
        Some(format!("bytes 10-{}/{length}", 10 + RESPONSE_WINDOW_BYTES - 1).as_str())
    );
}

#[test]
fn a_range_past_the_end_is_not_satisfiable() {
    let (store, _tmp) = store_with_media("unsatisfiable");
    for value in ["bytes=10-", "bytes=99-100", "bytes=-0"] {
        let response = serve(
            &with_range(get("douyin/a-1/post/w0/w0.mp4"), value),
            &store,
            "main",
        );
        assert_eq!(
            response.status(),
            StatusCode::RANGE_NOT_SATISFIABLE,
            "{value}"
        );
        assert!(response.body().is_empty(), "{value}");
        assert_eq!(
            text_of(&response, &header::CONTENT_RANGE).as_deref(),
            Some("bytes */10"),
            "{value}"
        );
    }
}

#[test]
fn a_video_over_the_whole_file_limit_is_only_served_by_range() {
    let (store, _tmp) = store_with_media("too-large");
    let path = "douyin/a-1/post/w0/huge.mp4";

    // No Range: a refusal, never the whole video in memory.
    let whole = serve(&get(path), &store, "main");
    assert_eq!(whole.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(whole.body().is_empty());

    // With a Range: the window, as for any other video.
    let ranged = serve(&with_range(get(path), "bytes=1048576-"), &store, "main");
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(ranged.body().len() as u64, RESPONSE_WINDOW_BYTES);
    assert_eq!(
        text_of(&ranged, &header::CONTENT_RANGE).as_deref(),
        Some(
            format!(
                "bytes 1048576-{}/{}",
                1048576 + RESPONSE_WINDOW_BYTES - 1,
                WHOLE_FILE_MAX_BYTES + 1
            )
            .as_str()
        )
    );
}

// ---------------------------------------------------------------------------
// Method and headers
// ---------------------------------------------------------------------------

#[test]
fn a_head_request_carries_the_headers_and_no_body() {
    let (store, _tmp) = store_with_media("head");
    let response = serve(
        &with_method(get("douyin/a-1/post/w0/w0.mp4"), Method::HEAD),
        &store,
        "main",
    );
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.body().is_empty());
    assert_eq!(
        text_of(&response, &header::CONTENT_LENGTH).as_deref(),
        Some("10")
    );
    assert_eq!(
        text_of(&response, &header::ACCEPT_RANGES).as_deref(),
        Some("bytes")
    );
}

#[test]
fn only_get_and_head_are_served() {
    let (store, _tmp) = store_with_media("method");
    let response = serve(
        &with_method(get("douyin/a-1/post/w0/w0.mp4"), Method::POST),
        &store,
        "main",
    );
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(response.body().is_empty());
    assert_eq!(
        text_of(&response, &header::ALLOW).as_deref(),
        Some("GET, HEAD")
    );
}

#[test]
fn no_response_ever_carries_a_cors_header() {
    let (store, _tmp) = store_with_media("no-cors");
    let requests = [
        get("douyin/a-1/post/w0/w0.mp4"),
        with_range(get("douyin/a-1/post/w0/w0.mp4"), "bytes=0-3"),
        with_range(get("douyin/a-1/post/w0/w0.mp4"), "bytes=99-"),
        get("douyin/a-1/post/w0/w0_cover.jpg"),
        get("../outside.mp4"),
    ];
    for request in requests {
        let response = serve(&request, &store, "main");
        assert_no_cors(&response);
    }
    assert_no_cors(&serve(&get("douyin/a-1/post/w0/w0.mp4"), &store, "login"));
}

/// Asserts the body-carrying headers describe the body that is sent.
fn assert_lengths_agree(response: &Response<Body>) {
    if let Some(length) = text_of(response, &header::CONTENT_LENGTH) {
        assert_eq!(
            length.parse::<usize>().expect("Content-Length is a number"),
            response.body().len(),
            "Content-Length must be the length of the body"
        );
    }
    if let Some(range) = text_of(response, &header::CONTENT_RANGE) {
        // `bytes <first>-<last>/<total>`: last - first + 1 is the body.
        let (span, _) = range
            .trim_start_matches("bytes ")
            .split_once('/')
            .expect("Content-Range is bytes <first>-<last>/<total>");
        let (first, last) = span.split_once('-').expect("the span has two ends");
        let first: usize = first.parse().expect("the first byte is a number");
        let last: usize = last.parse().expect("the last byte is a number");
        assert_eq!(last - first + 1, response.body().len(), "{range}");
    }
}

#[test]
fn a_bounded_range_on_a_long_file_returns_only_the_bytes_it_asked_for() {
    // A review finding: a bounded range used to be widened to a whole
    // response window whatever it asked for.
    let (store, tmp) = store_with_media("narrow-range");
    let path = tmp.root().join("douyin/a-1/post/w0/big.mp4");
    let length = RESPONSE_WINDOW_BYTES + 100;

    let response = serve(
        &with_range(get("douyin/a-1/post/w0/big.mp4"), "bytes=100-199"),
        &store,
        "main",
    );

    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.body().len(), 100, "the hundred bytes asked for");
    assert_eq!(response.body().as_ref(), &tail_of(&path, 100)[..100]);
    assert_eq!(
        text_of(&response, &header::CONTENT_RANGE).as_deref(),
        Some(format!("bytes 100-199/{length}").as_str())
    );
    assert_eq!(
        text_of(&response, &header::CONTENT_LENGTH).as_deref(),
        Some("100")
    );
    assert_lengths_agree(&response);

    // The last bounded range inside the window is exact as well.
    let edge = RESPONSE_WINDOW_BYTES as usize - 10;
    let response = serve(
        &with_range(
            get("douyin/a-1/post/w0/big.mp4"),
            &format!("bytes={edge}-{}", edge + 9),
        ),
        &store,
        "main",
    );
    assert_eq!(response.body().len(), 10);
    assert_lengths_agree(&response);
}

#[test]
fn every_body_carries_its_own_length() {
    // The length headers are read off the body that is sent, never off
    // the size the file had a moment earlier.
    let (store, _tmp) = store_with_media("lengths");
    let requests = [
        get("douyin/a-1/post/w0/w0.mp4"),
        with_range(get("douyin/a-1/post/w0/w0.mp4"), "bytes=3-7"),
        with_range(get("douyin/a-1/post/w0/big.mp4"), "bytes=10-"),
        with_range(get("douyin/a-1/post/w0/big.mp4"), "bytes=4096-8191"),
    ];
    for request in requests {
        let response = serve(&request, &store, "main");
        assert!(!response.body().is_empty(), "a body-carrying answer");
        assert_lengths_agree(&response);
    }
}

#[test]
fn a_request_past_the_in_flight_limit_is_refused_until_a_permit_frees() {
    // A semaphore with one permit, already held: the next request is
    // refused without being read, and served as soon as the permit frees.
    let (store, _tmp) = store_with_media("in-flight");
    let admission = Semaphore::new(1);
    let held = admission.try_acquire().expect("the one permit is free");

    let refused = serve_admitted(
        &admission,
        &get("douyin/a-1/post/w0/w0.mp4"),
        Some(&store),
        "main",
    );
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(refused.body().is_empty(), "a refused request reads nothing");

    drop(held);
    let served = serve_admitted(
        &admission,
        &get("douyin/a-1/post/w0/w0.mp4"),
        Some(&store),
        "main",
    );
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.body().as_ref(), SMALL);
    assert!(
        admission.try_acquire().is_ok(),
        "an answered request gives its permit back"
    );
    assert_eq!(MAX_IN_FLIGHT_REQUESTS, 4, "the documented limit");
}

#[test]
fn a_request_without_a_managed_store_is_refused() {
    let admission = Semaphore::new(MAX_IN_FLIGHT_REQUESTS);
    let response = serve_admitted(&admission, &get("a/b.mp4"), None, "main");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.body().is_empty());
}

#[test]
fn a_panicking_worker_is_answered_with_an_internal_error() {
    // The worker guard the logging standard asks for, through the same
    // entry the scheme's blocking-pool task runs behind.
    let response = guarded("test job", || -> Response<Body> {
        panic!("a job that panics")
    });
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(response.body().is_empty());
}

#[test]
fn an_uppercase_extension_is_a_video_container() {
    let (store, _tmp) = store_with_media("uppercase");
    let response = serve(&get("douyin/a-1/post/w0/clip.MP4"), &store, "main");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body().as_ref(), b"uppercase clip");
    assert_eq!(
        text_of(&response, &header::CONTENT_TYPE).as_deref(),
        Some("video/mp4")
    );
}

/// Request spellings that name a file other than what their text says,
/// each given already escaped. On Windows the platform resolves them to
/// another file or device; everywhere they must be refused without a
/// byte.
#[test]
fn spellings_that_resolve_to_another_file_are_refused() {
    let (store, tmp) = store_with_media("spellings");
    // The `mut` is Windows-only in effect (the cfg(windows) block below is
    // the only pusher); spelling it per-platform keeps both the host and
    // the Android cross-target check warning-free.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut cases: Vec<(&str, &str)> = vec![
        // A backslash-separated parent escape.
        ("backslash parent escape", "..%5C..%5Coutside.mp4"),
        // The verbatim and device namespaces, percent-encoded.
        ("verbatim prefix", "%5C%5C%3F%5CC%3A%5Coutside.mp4"),
        ("device namespace", "%5C%5C.%5CC%3A%5Coutside.mp4"),
        // A NUL byte: the platform would stop reading the path there.
        ("nul byte", "douyin/a-1/post/w0/notes.txt%00.mp4"),
        // A trailing dot or space is not the stored name.
        ("trailing dot", "douyin/a-1/post/w0/w0.mp4."),
        ("trailing space", "douyin/a-1/post/w0/w0.mp4%20"),
        // A colon names an alternate data stream on NTFS, never a file.
        (
            "alternate data stream",
            "douyin/a-1/post/w0/notes.txt%3Aclip.mp4",
        ),
    ];
    #[cfg(windows)]
    {
        // Reserved device names resolve to devices from any directory.
        cases.push(("nul device", "douyin/a-1/post/w0/NUL.mp4"));
        cases.push(("console device", "douyin/a-1/post/w0/CON.mp4"));
    }
    // The outside file the escapes aim at exists, so a refusal is the
    // boundary's doing and not the file's absence.
    fs::write(tmp.base.join("outside.mp4"), b"outside video").unwrap();
    #[cfg(windows)]
    {
        // The alternate data stream exists on the text file, so refusing
        // it is the boundary's doing as well.
        let stream = tmp.root().join("douyin/a-1/post/w0/notes.txt:clip.mp4");
        match fs::write(&stream, b"stream bytes") {
            Ok(()) => {
                assert_eq!(fs::read(&stream).unwrap(), b"stream bytes", "the stream exists");
            }
            Err(error) => eprintln!("note: this filesystem has no alternate data streams ({error}); that case is not exercised"),
        }
    }
    for (label, escaped) in cases {
        let response = serve(&get_escaped(escaped), &store, "main");
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{label}: {escaped:?}"
        );
        assert!(
            response.body().is_empty(),
            "{label}: no byte of what it resolves to is served"
        );
    }
}

/// A file-symlink with a video name pointing at a non-video file inside
/// the library: the request's text says video, the file it opens is
/// not — refused by the check on the opened file. Creating file symlinks
/// needs a privilege Windows grants only in Developer Mode or to an
/// elevated prompt, so the test is `#[ignore]`d rather than passing
/// unexercised where the privilege is missing; run it explicitly there:
/// `cargo test --test ipc_library_media -- --ignored symlink`.
#[cfg(windows)]
#[test]
#[ignore = "creating a file symlink needs a privilege Windows grants only in Developer Mode or to an elevated prompt"]
fn a_symlink_with_a_video_name_is_judged_by_the_file_it_opens() {
    let (store, tmp) = store_with_media("symlink");
    let link = tmp.root().join("douyin/a-1/post/w0/looks.mp4");
    std::os::windows::fs::symlink_file("notes.txt", &link)
        .expect("this machine grants the file-symlink privilege");
    assert_eq!(
        fs::read(&link).unwrap(),
        b"plain notes",
        "the link opens the text file"
    );
    let response = serve(&get("douyin/a-1/post/w0/looks.mp4"), &store, "main");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        response.body().is_empty(),
        "the text file's bytes never leave as video"
    );
}

/// A file-symlink with a video name pointing at a non-video file inside
/// the library: the request's text says video, the file it opens is
/// not — refused by the check on the opened file. On Unix creating a
/// file symlink needs no privilege, so this variant runs by default
/// and keeps that refusal branch covered; the Windows twin above
/// stays `#[ignore]`d there, where the privilege is not granted.
#[cfg(not(windows))]
#[test]
fn a_symlink_with_a_video_name_is_judged_by_the_file_it_opens() {
    let (store, tmp) = store_with_media("symlink");
    let link = tmp.root().join("douyin/a-1/post/w0/looks.mp4");
    std::os::unix::fs::symlink("notes.txt", &link).expect("the file symlink builds");
    assert_eq!(
        fs::read(&link).unwrap(),
        b"plain notes",
        "the link opens the text file"
    );
    let response = serve(&get("douyin/a-1/post/w0/looks.mp4"), &store, "main");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        response.body().is_empty(),
        "the text file's bytes never leave as video"
    );
}

/// Asserts the response grants no cross-origin access.
fn assert_no_cors(response: &Response<Body>) {
    let granted: Vec<String> = response
        .headers()
        .keys()
        .map(|name| name.as_str().to_owned())
        .filter(|name| name.to_ascii_lowercase().starts_with("access-control-"))
        .collect();
    assert!(
        granted.is_empty(),
        "{} must not carry CORS headers",
        response.status()
    );
    let headers: HeaderMap = response.headers().clone();
    assert!(!headers.contains_key("access-control-allow-origin"));
}

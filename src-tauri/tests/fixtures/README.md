# Test fixtures and golden vectors

`src-tauri/tests/fixtures/` holds the checked-in data files the test
suites read, and `fixtures/golden/` holds the expected-output side of
input/output comparison tests. Phase 0 ships the convention only — the
first real vectors arrive with the signature engine (Phase 1), whose
byte-exact "Rust output vs. Python original" comparison (see
`docs/contributing/contributing.zh-CN.md` 测试规范) is exactly what
golden files are for.

## Purpose

| Directory | Holds | Direction |
|-----------|-------|-----------|
| `fixtures/` | Input data the test feeds into the code under test (URLs, request parameter sets, config files, API payloads) | test → code |
| `fixtures/golden/` | Expected outputs the code's actual output is compared against (signature digests, canonical strings) | code → comparison |

A golden test is the pairing: one input file in `fixtures/`, one
expected-output file in `fixtures/golden/`, **matched by file-name
stem**. The input decides what runs; the golden file decides what
"correct" means.

## Naming

- `snake_case`, ASCII, no spaces; extension carries the format
  (`.txt` for text, `.toml` for TOML, `.json` for JSON, `.bin` for
  binary).
- Feature-prefixed stems so listings group related cases:
  `sign_request_basic.txt`, `sign_request_empty_path.txt`, …
- The golden partner of `fixtures/<stem>.<input-ext>` is
  `fixtures/golden/<stem>.<golden-ext>` — same stem, the extension may
  differ (a URL in, a signature string out).

## Referencing from tests

Prefer compile-time embedding — it keeps tests hermetic and fails the
build when a referenced file is missing or moves:

```rust
let input = include_str!("fixtures/sign_request_basic.txt");
let expected = include_str!("fixtures/golden/sign_request_basic.txt");
assert_eq!(compute_signature(input), expected);
```

Use runtime reads (`fs::read` with the `CARGO_MANIFEST_DIR`-relative
path `tests/fixtures/...`) only for files too large or too numerous to
embed.

## Rules

- Fixtures are **inputs, never outputs**: tests write nothing into this
  tree; scratch output belongs under `target/`.
- Golden files are hand-reviewed expected values. When a change is
  intentionally behavior-altering, update the golden file in the same
  commit and say why in the message — a "just re-generate" without
  review defeats the comparison.
- No real credentials or captured secrets: Cookie/msToken/session
  samples must be synthetic placeholders (the redaction tests build
  their inputs in code for exactly this reason).
- UTF-8, LF line endings, no BOM.

## Current structure

The platform-adapter contract suite (T 1.1, FR-PL-06) landed the first
real fixture family: `mock_*.json` — raw responses of the mock platform
that stands in for a newly integrated adapter (work details, including
the watermarked-only fallback case of FR-DL-10-A2; listing pages; raw
error bodies). Expected outputs are asserted structurally in
`src-tauri/tests/platform_contract.rs`, so a failure names the field;
byte-exact golden files remain reserved for the signature engine
(T 1.3+), whose "Rust output vs. Python original" comparison is a byte
string — see `golden/README.md`.

The douyin URL parser suite (T 1.3, FR-DL-01-A1) adds
`douyin_short_link_share.json`: a synthetic share text and the redirect
chain the local mock HTTP server answers with (the test substitutes the
listener port for `{{port}}`); the expected target is asserted
structurally in `src-tauri/tests/douyin_url_parser.rs`.

```
tests/fixtures/
├── README.md                           ← this file
├── douyin_short_link_share.json       ← douyin: share text + mock 302 chain (T 1.3)
├── mock_work_video.json               ← mock platform: video work detail
├── mock_work_gallery.json             ← mock platform: gallery work detail
├── mock_work_watermarked.json        ← mock platform: watermarked-only work
├── mock_author_posts_page1.json      ← mock platform: listing page (has_more)
├── mock_author_posts_page2.json      ← mock platform: listing page (end)
├── mock_my_likes_page1.json             ← mock platform: account-likes page
├── mock_error_paid.json                ← raw error bodies → AdapterError
├── mock_error_drm.json                    (anti-corruption translation,
├── mock_error_rate_limited.json           pinned by the contract suite)
├── mock_error_not_found.json
├── mock_error_login.json
├── mock_error_not_public.json
└── golden/
    ├── README.md                      ← the golden-side notes below
    └── (Phase 1) sign_request_basic.txt   ← expected output for
                                             fixtures/sign_request_basic.txt
```

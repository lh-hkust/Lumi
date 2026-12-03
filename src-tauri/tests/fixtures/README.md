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

## Example structure (no real vectors yet)

```
tests/fixtures/
├── README.md                          ← this file
└── golden/
    ├── README.md                      ← the golden-side notes below
    └── (Phase 1) sign_request_basic.txt   ← expected output for
                                             fixtures/sign_request_basic.txt
```

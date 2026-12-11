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

The douyin work-metadata suite (T 1.4, FR-DL-01 采集 + FR-DL-10/11)
adds the `douyin/` family: raw `aweme_detail` responses of the real
douyin endpoints (field names and nesting faithful to the shapes the
reference implementation parses; every value synthetic). The clean-video
fixture also carries a top-level `"msToken"` key — not a real response
field, but a deliberate synthetic sensitive key that pins the audit
scrub (`WorkMeta.raw_json` must retain the body with the token
redacted). The `douyin/tls/` pair is the mock backend's TLS identity
(self-signed test CA + leaf certificate for the three mocked hosts),
because the adapter's endpoints are https constants and the suite's
resolve override therefore delivers real TLS handshakes. Regenerate the
pair with openssl (Git for Windows ships it):

```sh
cd tests/fixtures/douyin/tls
OPENSSL_CONF=/dev/null openssl req -x509 -newkey rsa:2048 -keyout ca_key.pem \
  -out ca_cert.pem -days 3650 -nodes -subj "//CN=lumicatch-test-mock-ca" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
OPENSSL_CONF=/dev/null openssl req -newkey rsa:2048 -keyout mock_cert_key.pem \
  -out mock_cert.csr -nodes -subj "//CN=www.douyin.com"
printf "subjectAltName=DNS:www.douyin.com,DNS:log.snssdk.com,DNS:api.amemv.com\n" > mock_cert.ext
OPENSSL_CONF=/dev/null openssl x509 -req -in mock_cert.csr -CA ca_cert.pem \
  -CAkey ca_key.pem -CAcreateserial -out mock_cert.pem -days 3650 -extfile mock_cert.ext
rm mock_cert.csr mock_cert.ext ca_cert.srl   # ca_key.pem stays for re-signing
```

Expected outputs are asserted structurally in
`src-tauri/tests/douyin_work_meta.rs` (a local TLS mock serves the
fixtures; signatures run through the real T 1.2 engine — only the HTTP
responses are mocked).

```
tests/fixtures/
├── README.md                           ← this file
├── douyin/                             ← douyin detail responses (T 1.4)
│   ├── detail_video_clean.json         ← clean video: bit_rate tiers, mixed watermark
│   ├── detail_video_watermarked_only.json ← FR-DL-10-A2: watermark fallback
│   ├── detail_paid.json                ← FR-DL-11-A1: charge_info.is_charge_content
│   ├── detail_drm.json                 ← FR-DL-11-A2: video.is_need_set_cookie
│   ├── detail_gallery.json             ← gallery: sources, positions, live photo
│   ├── detail_story_filtered.json      ← web story_25_filter → App fallback
│   ├── detail_filter_other.json        ← non-story filter → next aid candidate
│   ├── detail_login_required.json      ← status_code 2483 → LoginExpired
│   ├── detail_empty.json               ← answered-but-empty → TargetNotFound
│   ├── app_device_register.json        ← App chain: device_register answer
│   ├── app_detail_story.json           ← App chain: aweme_detail answer
│   └── tls/                            ← the mock backend's TLS identity
│       ├── ca_cert.pem                 ← self-signed test CA (client trust)
│       ├── ca_key.pem                  ← CA key (re-signing only)
│       ├── mock_cert.pem               ← leaf certificate (SANs: the 3 hosts)
│       └── mock_cert_key.pem           ← leaf key (PKCS8)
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
├── hostile_activation_codes.txt            ← activation: malformed code
├── hostile_activation_record_missing_code.json      samples + one forged; record
├── hostile_activation_record_wrong_types.json       payloads with fields missing
├── activation_dev_issued_code.txt            ← activation: a code the development
└── golden/
    ├── README.md                      ← the golden-side notes below
    └── (Phase 1) sign_request_basic.txt   ← expected output for
                                             fixtures/sign_request_basic.txt
```

## The hostile activation samples (T 4.6 / FR-SH-09)

The activation suite keeps its **hostile** inputs apart from the seed
states, under the `hostile-` prefix (contributing.zh-CN.md 测试规范):
`hostile_activation_codes.txt` (one sample per line — a bare prefix, a
truncated code, a padded or over-long one, another version tag, and one
wire-shaped code whose signature is all zeros) and the two
`hostile_activation_record_*.json` on-disk record payloads (one without
its `code`, one with fields of the wrong type — what a damaged or
hand-edited `activation.json` looks like). The suite embeds them with
`include_str!` (`tests/activation.rs`). The samples that depend on a
key or a clock — a code signed by another issuer, a code bound to another
device, an expired one — are built in the test code from the test-only
issuer key pair, so no fixture carries key material.

## The activation golden sample (T 4.6 / FR-SH-09)

`activation_dev_issued_code.txt` holds one activation code that the
development issuer tool printed for the sample device
`5a5a5a5a-5a5a5a5a-5a5a5a5a-5a5a5a5a` (no expiry).
`tests/activation.rs` verifies it against the trust anchor the app
ships (`ACTIVATION_DEV_PUBLIC_KEY`), which pins the tool-to-app chain.
When the trust anchor is replaced, re-issue the sample in the same
change: `cargo run --offline --example issue_activation -- --device 5a5a5a5a-5a5a5a5a-5a5a5a5a-5a5a5a5a --scope stable --forever`
(the test asserts the sample's scope is stable and its validity
endless — a stable code without an explicit validity is refused at
issue time, ACT-03).

# TikTok fixtures (T 5.1)

Raw TikTok web-API responses for the T 5.1 contract suites
(`tests/tiktok_url_parser.rs` + `tests/tiktok_work_meta.rs`), served by a
local mock HTTP server (the douyin suites' methodology: only the HTTP
responses are mocked — the signatures are computed by the real same-engine
X-Bogus/msToken port).

## 来源与脱敏口径 (synthetic-but-field-faithful)

Structure, field names, and types follow the TikTok web `itemStruct` family
(the bytedance sibling of the douyin `aweme_detail` shapes
`platform/douyin/meta.rs` parses, camelCased to TikTok's spelling), from
knowledge of TikTok's web API plus the douyin field family — **every value
is synthetic**. No real user identifiers, media URLs, or Cookie/Token
fragments appear anywhere: every id / handle / secUid / URL is a
synthetic placeholder, and `detail_video_clean.json` carries a top-level
`"msToken"` key that is not a real response field but a deliberate
synthetic sensitive key pinning the audit scrub (`WorkMeta.raw_json`
retains the body with the token redacted) — the douyin fixtures' same
device.

**ASSUMPTION ledger**: endpoint behaviors a reference does not pin are
marked ASSUMPTION in the module docs of
`src-tauri/src/platform/tiktok/{meta,list}.rs` (the statusCode
login/unavailable families, the `privateAccount` visibility signal, the
`chargeInfo`/`isNeedSetCookie` paid/DRM markers, the msToken shape) —
acceptance is mock contract-driven; the real chain verifies at the L5
smoke.

## Files

```
fixtures/tiktok/
├── README.md                          ← this file
├── detail_video_clean.json            ← clean video: bitrateInfo tiers, mixed
│                                        watermark mirrors, music, scrub pin
├── detail_video_watermarked_only.json ← FR-DL-10-A2: only downloadAddr
├── detail_photo.json                  ← 图集: imagePost positions, hinted URL
├── detail_paid.json                   ← FR-DL-11-A1: chargeInfo.isChargeContent
├── detail_drm.json                    ← FR-DL-11-A2: video.isNeedSetCookie
├── detail_login_required.json         ← statusCode 401 → LoginExpired
├── detail_not_found.json              ← statusCode 10221 → TargetNotFound
├── detail_empty.json                  ← answered-but-empty → TargetNotFound
├── user_detail.json                   ← handle→secUid resolution (public)
├── user_detail_private.json           ← privateAccount → TargetNotPublic
├── user_detail_not_found.json         ← unknown handle → TargetNotFound
├── posts_page1.json                   ← posts listing page 1 (paid entry → stub)
├── posts_page2.json                   ← posts listing page 2 (hasMore 0)
├── short_link_share.json              ← share text + mock 302 chain (T 5.1)
└── tls/                               ← the mock backend's TLS identity
    ├── ca_cert.pem                    ← self-signed test CA (client trust)
    ├── ca_key.pem                     ← CA key (re-signing only)
    ├── mock_cert.pem                  ← leaf (SANs: www/vm/vt.tiktok.com)
    └── mock_cert_key.pem              ← leaf key (PKCS8)
```

The `tls/` pair is the mock backend's TLS identity — the adapter's
endpoints are https constants, so the suite's resolve override delivers
real TLS handshakes and the certificate must cover the mocked host. It is
self-signed, test-only, and worthless outside this suite. Regenerate with
openssl (Git for Windows ships it), the douyin README's recipe adapted to
the TikTok hosts:

```sh
cd tests/fixtures/tiktok/tls
OPENSSL_CONF=/dev/null openssl req -x509 -newkey rsa:2048 -keyout ca_key.pem \
  -out ca_cert.pem -days 3650 -nodes -subj "//CN=lumicatch-tiktok-test-mock-ca" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
OPENSSL_CONF=/dev/null openssl req -newkey rsa:2048 -keyout mock_cert_key.pem \
  -out mock_cert.csr -nodes -subj "//CN=www.tiktok.com"
printf "subjectAltName=DNS:www.tiktok.com,DNS:vm.tiktok.com,DNS:vt.tiktok.com\n" > mock_cert.ext
OPENSSL_CONF=/dev/null openssl x509 -req -in mock_cert.csr -CA ca_cert.pem \
  -CAkey ca_key.pem -CAcreateserial -out mock_cert.pem -days 3650 -extfile mock_cert.ext
rm mock_cert.csr mock_cert.ext ca_cert.srl   # ca_key.pem stays for re-signing
```

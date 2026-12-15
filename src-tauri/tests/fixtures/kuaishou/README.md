# Kuaishou fixtures (T 5.3)

Raw Kuaishou web-GraphQL responses for the T 5.3 contract suites
(`tests/kuaishou_url_parser.rs` + `tests/kuaishou_work_meta.rs`), served by a
local mock TLS server (the douyin/TikTok suites' methodology: only the HTTP
responses are mocked — the chain itself sends no signature, so there is no
signing to fake; the GraphQL request grammar rides the real code).

## 来源与脱敏口径 (synthetic-but-field-faithful)

Structure, field names, and types follow the Kuaishou web GraphQL
`visionVideoDetail` / `visionProfilePhotoList` answer family (the
`data.<operation>.photo` / `photoList` shapes), from knowledge of Kuaishou's
web API — **every value is synthetic**. No real user identifiers, media
URLs, or Cookie/Token fragments appear anywhere: every id / principalId /
URL is a synthetic placeholder, and `detail_video_clean.json` carries a
top-level `"token"` key that is not a real response field but a deliberate
synthetic sensitive key pinning the audit scrub (`WorkMeta.raw_json` retains
the body with the token redacted) — the douyin/TikTok fixtures' same device.

**ASSUMPTION ledger**: endpoint behaviors a reference does not pin are
marked ASSUMPTION in the module docs of
`src-tauri/src/platform/kuaishou/{meta,list}.rs` — the GraphQL status/result
code families (login 401 / unavailable 1000001 / private-profile result 2),
the `payInfo.needPay` / `drmProtected` paid/DRM markers (deliberately NOT
requested by the M5 query document — they are read defensively so a
schema-verified spelling joins the query at L5), the representation
`height` quality label (same defensive-read caliber), the `pcursor` end
markers (`""` / `no_more`), the `photo.timestamp` **unit** (read as
seconds — public references describe Kuaishou's web GraphQL `timestamp` as
milliseconds and the reference family pins neither; the fixtures carry
10-digit second-epoch values, so the mock contract pins the seconds
reading and the L5 smoke explicitly verifies the unit), and the `did`
device-cookie face — acceptance is mock contract-driven; the real chain
verifies at the L5 smoke, and a real signature need there is a
stop-and-report-Lead trigger.

## Files

```
fixtures/kuaishou/
├── README.md                          ← this file
├── detail_video_clean.json            ← clean video: manifest representation
│                                        tiers, mixed watermark mirrors, the
│                                        synthetic sensitive-key scrub pin
├── detail_video_watermarked_only.json ← FR-DL-10-A2: only watermarked urls
├── detail_gallery.json               ← 图集: movieList positions, hinted URL
├── detail_paid.json                  ← FR-DL-11-A1: payInfo.needPay
├── detail_drm.json                   ← FR-DL-11-A2: drmProtected
├── detail_login_required.json        ← status 401 → LoginExpired
├── detail_not_found.json             ← status 1000001 → TargetNotFound
├── detail_empty.json                 ← status 0 without photo → TargetNotFound
├── profile_page1.json                ← posts listing page 1 (paid entry → stub)
├── profile_page2.json                ← posts listing page 2 (pcursor no_more)
├── profile_not_public.json           ← result 2 → TargetNotPublic
├── profile_empty.json                ← result 1, empty list (trait default
│                                        profile derivation → TargetNotFound)
├── short_link_share.json              ← share text + mock 302 chain (T 5.3)
└── tls/                               ← the mock backend's TLS identity
    ├── ca_cert.pem                   ← self-signed test CA (client trust)
    ├── ca_key.pem                    ← CA key (re-signing only)
    ├── mock_cert.pem                 ← leaf (SANs: www/v/live.kuaishou.com)
    └── mock_cert_key.pem             ← leaf key (PKCS8)
```

The `tls/` pair is the mock backend's TLS identity — the adapter's GraphQL
endpoint is an https constant, so the suite's resolve override delivers real
TLS handshakes and the certificate must cover the mocked host. It is
self-signed, test-only, and worthless outside this suite. Regenerate with
openssl (Git for Windows ships it), the douyin README's recipe adapted to
the Kuaishou hosts:

```sh
cd tests/fixtures/kuaishou/tls
OPENSSL_CONF=/dev/null openssl req -x509 -newkey rsa:2048 -keyout ca_key.pem \
  -out ca_cert.pem -days 3650 -nodes -subj "//CN=lumicatch-kuaishou-test-mock-ca" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
OPENSSL_CONF=/dev/null openssl req -newkey rsa:2048 -keyout mock_cert_key.pem \
  -out mock_cert.csr -nodes -subj "//CN=www.kuaishou.com"
printf "subjectAltName=DNS:www.kuaishou.com,DNS:v.kuaishou.com,DNS:live.kuaishou.com\n" > mock_cert.ext
OPENSSL_CONF=/dev/null openssl x509 -req -in mock_cert.csr -CA ca_cert.pem \
  -CAkey ca_key.pem -CAcreateserial -out mock_cert.pem -days 3650 -extfile mock_cert.ext
rm mock_cert.csr mock_cert.ext ca_cert.srl   # ca_key.pem stays for re-signing
```

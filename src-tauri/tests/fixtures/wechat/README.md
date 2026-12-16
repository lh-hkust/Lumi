# WeChat Channels fixtures (T 5.6, the A arm)

Raw finder-preview answers (`POST /finder-preview/api/feed/get_feed_info`, the
shortUri face) for the T 5.6 contract suites (`tests/wechat_url_parser.rs` +
`tests/wechat_work_meta.rs`), served by a local mock TLS server (the
douyin/TikTok/Kuaishou suites' methodology: only the HTTP responses are
mocked — the chain signs nothing, so there is no signing to fake; the request
grammar rides the real code).

**The A arm only.** This milestone collects the direct-link arm: the media
addresses are taken as-is. No fixture here is encrypted, no golden vector
exists for this platform, and no decryption parameter exists anywhere in the
tree — the B arm (Isaac64 prefix transform) is an architecture-level change
that needs the user's sign-off and its own task.

## 来源与脱敏口径 (synthetic-but-field-faithful)

Structure, field names, and types follow the finder-preview answer family the
reference implementations document (`data.feedInfo.*` / `data.authorInfo.*`:
`h264VideoInfo.videoUrl` / `videoUrl` / `h265VideoInfo.videoUrl`, the gallery
`picInfo[].url`, the original sound `bgmInfo.bgmUrl`) — **every value is
synthetic**. No real user identifier, media URL, Cookie, or token appears
anywhere: every id / URL is a synthetic placeholder on an `.example` host, and
`feed_video_h264.json` carries a top-level `baseReq.generalToken` key that is
not a real answer field but a deliberate synthetic sensitive key pinning the
audit scrub (`WorkMeta.raw_json` retains the body with the token redacted) —
the douyin `msToken` / Kuaishou `token` device.

The `*CountFmt` statistics ride the audit payload only: they are not contract
fields and no `WorkMeta` field carries them.

## ASSUMPTION ledger

Endpoint behaviors no reference pins are marked ASSUMPTION in the module docs
of `src-tauri/src/platform/wechat/{meta,token,url}.rs` — the request grammar's
unpinned corners (`_rid` shape is pinned, the Referer's token/eid composition
is not), the refusal shapes (ASSUMPTION-03: the token-gate and
item-unavailable numeric families `TOKEN_REFUSAL_CODES` /
`FEED_NOT_FOUND_CODES`, the paid/DRM marker family `payInfo.needPay` / `isPaid`
/ `drmProtected` / `isDrm`, the HTTP 401/403 token-gate refusal), the
title/description/cover/publication-time field names (ASSUMPTION-04, read
defensively over documented candidate lists and `None` when absent), the
short link's 302 landing (ASSUMPTION-02), the TokenSource lanes' exchange
endpoints (ASSUMPTION-01 — no lane is implemented in this milestone), and
whether one work can carry several sph short codes (ASSUMPTION-05).
Acceptance is mock contract-driven; the real chain verifies at the L5 smoke,
and a real signature need there is a stop-and-report-Lead trigger.

## Files

```
fixtures/wechat/
├── README.md                          ← this file
├── feed_video_h264.json               ← authorized video: h264 + base + h265
│                                        tiers, the synthetic generalToken
│                                        scrub pin
├── feed_video_h265_only.json          ← encoding fallback: h265 tier only
├── feed_gallery.json                  ← 图集: picInfo order = positions,
│                                        bgmInfo.bgmUrl audio track
├── feed_anonymous_degraded.json       ← author card + cover only → LoginExpired
├── feed_token_expired.json            ← token refusal → LoginExpired
├── feed_error_not_found.json          ← item-unavailable → TargetNotFound
├── feed_error_rate_limited.json       ← 429 body (+Retry-After header)
├── feed_paid.json                     ← payInfo.needPay → PaidContent
├── feed_drm.json                      ← drmProtected → DrmContent
└── tls/                               ← the mock backend's TLS identity
    ├── ca_cert.pem                    ← self-signed test CA (client trust)
    ├── ca_key.pem                     ← CA key (re-signing only)
    ├── mock_cert.pem                  ← leaf (SANs: channels./weixin.qq.com)
    └── mock_cert_key.pem              ← leaf key (PKCS8)
```

The `tls/` four-piece is the mock backend's TLS identity — the adapter's
endpoint is an https constant, so the suite's resolve override delivers real
TLS handshakes and the certificate must cover the mocked hosts (the feed host
`channels.weixin.qq.com` and the share short host `weixin.qq.com`). It is
self-signed, test-only, and worthless outside this suite. Regenerate with
openssl (Git for Windows ships it), the douyin/Kuaishou README's recipe
adapted to the WeChat Channels hosts:

```sh
cd tests/fixtures/wechat/tls
OPENSSL_CONF=/dev/null openssl req -x509 -newkey rsa:2048 -keyout ca_key.pem \
  -out ca_cert.pem -days 3650 -nodes -subj "//CN=lumicatch-wechat-test-mock-ca" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
OPENSSL_CONF=/dev/null openssl req -newkey rsa:2048 -keyout mock_cert_key.pem \
  -out mock_cert.csr -nodes -subj "//CN=channels.weixin.qq.com"
printf "subjectAltName=DNS:channels.weixin.qq.com,DNS:weixin.qq.com\n" > mock_cert.ext
OPENSSL_CONF=/dev/null openssl x509 -req -in mock_cert.csr -CA ca_cert.pem \
  -CAkey ca_key.pem -CAcreateserial -out mock_cert.pem -days 3650 -extfile mock_cert.ext
rm mock_cert.csr mock_cert.ext ca_cert.srl   # ca_key.pem stays for re-signing
```

`tests/fixtures/wechat_sph_share.json` (outside this directory, the douyin
`douyin_short_link_share.json` precedent) holds the share text plus the mock
302 chain the URL suite expands; the test substitutes the listener port for
`{{port}}`.

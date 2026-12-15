# Xiaohongshu fixtures (T 5.4)

Raw Xiaohongshu web-API answers for the T 5.4 contract suites
(`tests/xiaohongshu_url_parser.rs` + `tests/xiaohongshu_work_meta.rs`), served
by a local mock TLS server (the douyin/TikTok/Kuaishou suites' methodology) —
**these are the sampled shapes of the x-s/x-t signature wall**, not a usable
API face: the T 5.4 chain ships no Xiaohongshu signature (the stop-and-report
caliber; no signing is faked, only the HTTP responses are mocked, and the
mocked responses are the wall's own answers).

## 来源与脱敏口径 (synthetic-but-field-faithful)

Every wall fixture reproduces an answer **sampled before the module was
written** (2026-12-15, anonymous desktop face, no credentials, synthetic ids):

* `detail_wall_signature.json` — the note-detail endpoint (`POST
  https://edith.xiaohongshu.com/api/sns/web/v1/feed`) answered **HTTP 406**
  with exactly this body (`{"code":-1,"success":false}`) to an unsigned
  request, and the **same 406 to a wrong `x-s`/`x-t` pair** — the gate is the
  signature, not the payload.
* `listing_wall_not_found.txt` — the author-posts endpoint (`POST
  https://edith.xiaohongshu.com/api/sns/web/v1/user_posted`) answered a plain
  **HTTP 404** with this Go-style body (`404 page not found`), with and without
  a wrong signature pair — the route is hidden from unsigned requests.
* `short_link_share.json` — a synthetic share text plus the mock redirect
  chain (the real xhslink.com host sampled a 307 to the
  `www.xiaohongshu.com` landing page; the mock answers 302, the same hop
  family — the expansion walk reads any 3xx `Location` uniformly).

No real user identifiers, media URLs, or Cookie/Token fragments appear
anywhere: every id / code is a synthetic placeholder (`65711e54000000000b01d3c3`,
`5ff0e6410000000001008400`, `SynCode01`).

## The ASSUMPTION ledger (the stop-the-line report's fixture half)

Endpoint behaviors a reference does not pin are marked ASSUMPTION in the
module docs of `src-tauri/src/platform/xiaohongshu/{meta,list}.rs`:

* the **signature wall** itself — sampled, not assumed: the 406/404 families
  above, with the wall's answer family pinned by the mock fixtures (acceptance
  is mock contract-driven; the wall is the reported stop-the-line condition,
  and the Lead's ruling owns the metadata face's fate);
* the request grammar (the feed POST body with `source_note_id`, the
  user_posted query-string parameters) — the reference family's documented
  shape, ASSUMPTION-flagged (the wall answers before any body interpretation,
  so the grammar never decides anything on this lane; it is the face the
  future signature ruling will sign);
* every **answered** outcome beyond the sampled 406/404 — the wall family's
  bucket, never normalized: the wall-blocked face pins **no happy-path
  schema**, so no `WorkMeta` ever leaves the lane (in particular no
  `TargetNotFound` mapping — a request that never passed the gate cannot
  speak to the target's existence);
* the `webId` anonymous device-cookie face (from `sign_config.toml`'s
  `[xiaohongshu]` section) — carried honestly, never pretended to pass the
  gate.

## Files

```
fixtures/xiaohongshu/
├── README.md                          ← this file
├── detail_wall_signature.json        ← the sampled 406 wall body (the feed
│                                        face; missing and wrong signatures
│                                        answer the same)
├── listing_wall_not_found.txt         ← the sampled 404 wall body (the
│                                        user_posted face; the route is hidden
│                                        from unsigned requests)
├── short_link_share.json              ← share text + mock 302 chain (T 5.4)
└── tls/                               ← the mock backend's TLS identity
    ├── ca_cert.pem                   ← self-signed test CA (client trust)
    ├── ca_key.pem                     ← CA key (re-signing only)
    ├── mock_cert.pem                  ← leaf (SANs: edith/www.xiaohongshu.com)
    └── mock_cert_key.pem             ← leaf key (PKCS8)
```

The `tls/` pair is the mock backend's TLS identity — the adapter's endpoints
are https constants, so the suite's resolve override delivers real TLS
handshakes and the certificate must cover the mocked hosts. It is
self-signed, test-only, and worthless outside this suite. Regenerate with
openssl (Git for Windows ships it), the kuaishou README's recipe adapted to
the Xiaohongshu hosts:

```sh
cd tests/fixtures/xiaohongshu/tls
OPENSSL_CONF=/dev/null openssl req -x509 -newkey rsa:2048 -keyout ca_key.pem \
  -out ca_cert.pem -days 3650 -nodes -subj "//CN=lumicatch-xiaohongshu-test-mock-ca" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
OPENSSL_CONF=/dev/null openssl req -newkey rsa:2048 -keyout mock_cert_key.pem \
  -out mock_cert.csr -nodes -subj "//CN=edith.xiaohongshu.com"
printf "subjectAltName=DNS:edith.xiaohongshu.com,DNS:www.xiaohongshu.com\n" > mock_cert.ext
OPENSSL_CONF=/dev/null openssl x509 -req -in mock_cert.csr -CA ca_cert.pem \
  -CAkey ca_key.pem -CAcreateserial -out mock_cert.pem -days 3650 -extfile mock_cert.ext
rm mock_cert.csr mock_cert.ext ca_cert.srl   # ca_key.pem stays for re-signing
```

#!/usr/bin/env node
// mock-update-server — the T 4.5 dev lane's mock update service (the
// T 3.2 / T 4.8 mock-probe precedent: a loopback HTTP listener, part
// of the *test scaffolding*, never shipped with the app — the
// "no sidecar / no extra port" red line governs the app itself).
//
// Serves the tauri-plugin-updater 2.x manifest contract (read from the
// local registry source, `ReleaseManifestPlatform` + the static
// `platforms` map):
//
//   GET /beta/latest.json    — the beta channel's manifest
//   GET /stable/latest.json  — the stable channel's manifest
//   GET /pkg/<name>          — the signed package bytes
//
// Every package is minisign-signed by the lane's key; the signature is
// served *inside* the manifest. Behaviors are switchable through env
// or query so the three test states are drivable:
//
//   MODE=badsig   — the manifest's signature does not match the bytes
//                   (the refusal case: 校验失败报错不降级)
//   MODE=broken   — the manifest is malformed JSON (敌对: 清单坏字段)
//   MODE=empty    — HTTP 204 (the up-to-date answer)
//
// Usage (the integration tests spawn their own copy of this script on
// an ephemeral port; for a manual dev lane):
//   node scripts/mock-update-server.mjs [port]
//   LUMICATCH_DEV_UPDATE_PUBKEY=<printed key> ...

import { createHash, generateKeyPairSync, sign } from "node:crypto";
import http from "node:http";

// --- the minisign wire format (minisign-verify 0.2.5's contract) -----
//
// public key line  : base64( 0x45 0x64 ‖ key_id(8) ‖ ed25519 pubkey(32) )
// signature line   : base64( 0x45 0x64 ‖ key_id(8) ‖ signature(64) )
// trusted comment  : "trusted comment: " + payload
// global signature : base64( ed25519(sig(64) ‖ trusted-comment-payload) )
//
// The non-prehashed algorithm id (0x45 0x64, "Ed") is accepted by the
// plugin's verify(..., allow_legacy=true) path; the package itself is
// signed directly (no prehash).

const ALGORITHM = Buffer.from([0x45, 0x64]);

/** One channel's key pair plus the minisign encoding helpers. */
class MinisignKey {
  constructor() {
    const { publicKey, privateKey } = generateKeyPairSync("ed25519");
    const rawKey = publicKey.export({ type: "spki", format: "der" }).subarray(-32);
    // minisign's key id: the first 8 bytes of blake2b-512 over the raw
    // public key bytes.
    const keyId = createHash("blake2b512").update(rawKey).digest().subarray(0, 8);
    this.publicKey = publicKey;
    this.privateKey = privateKey;
    this.rawKey = rawKey;
    this.keyId = keyId;
  }

  /** The plugin's `pubkey` config value: base64 of the two-line `.pub`
   *  file text (the plugin's `base64_to_string` decodes the field before
   *  `PublicKey::decode` parses the two-line form). */
  pubkeyBase64() {
    const pubFile = `untrusted comment: minisign public key ${this.keyId.toString("hex")}\n${Buffer.concat([ALGORITHM, this.keyId, this.rawKey]).toString("base64")}`;
    return Buffer.from(pubFile, "utf8").toString("base64");
  }

  /** Signs `data`, answering the manifest's four-line signature block. */
  signatureBlock(data, trustedComment) {
    const signature = sign(null, data, this.privateKey);
    const trustedLine = `trusted comment: ${trustedComment}`;
    // The global signature covers the *payload* of the trusted-comment
    // line (the text after "trusted comment: ").
    const globalInput = Buffer.concat([signature, Buffer.from(trustedComment, "utf8")]);
    const globalSignature = sign(null, globalInput, this.privateKey);
    return [
      "untrusted comment: signature from the mock update server",
      Buffer.concat([ALGORITHM, this.keyId, signature]).toString("base64"),
      trustedLine,
      globalSignature.toString("base64"),
    ].join("\n");
  }
}

// --- the served release ---------------------------------------------------

const PACKAGE = Buffer.concat([
  Buffer.from("LumiCatch mock update package — T 4.5 integration lane\n"),
  Buffer.alloc(2048, 0x2a),
]);

function manifest(key, version, notes, signature) {
  // The static format with the platform entry the Windows updater
  // resolves: `windows-x86_64-nsis` first, then `windows-x86_64`.
  // The `signature` member is the whole four-line `.sig` block
  // base64-encoded once more (the plugin's `base64_to_string` decodes
  // the field before `Signature::decode` parses the text).
  const encoded = Buffer.from(signature, "utf8").toString("base64");
  return JSON.stringify({
    version,
    notes,
    pub_date: "2026-12-12T00:00:00Z",
    platforms: {
      "windows-x86_64-nsis": { url: "", signature: encoded },
      "windows-x86_64": { url: "", signature: encoded },
    },
  });
}

// --- the server ------------------------------------------------------------

const PORT = Number(process.argv[2] ?? 5182);
const MODE = (process.env.MODE ?? "ok").toLowerCase();

const beta = new MinisignKey();
const stable = new MinisignKey();

// The package URL needs the real port at request time; the manifest is
// therefore rendered per request.
function renderManifest(key, version, notes, signatureOverride) {
  let signature = key.signatureBlock(PACKAGE, `timestamp:0\tfile:pkg\tversion:${version}`);
  if (signatureOverride === "badsig") {
    // A valid minisign block over *different* bytes — the signature
    // itself is well-formed, it just does not verify against PACKAGE.
    signature = key.signatureBlock(Buffer.from("other bytes"), `timestamp:0\tfile:pkg\tversion:${version}`);
  }
  const body = manifest(key, version, notes, signature);
  return JSON.stringify(JSON.parse(body), (k, v) =>
    k === "url" && v === "" ? `http://localhost:${PORT}/pkg/app-${version}.zip` : v,
  );
}

const server = http.createServer((request, response) => {
  const url = new URL(request.url, `http://localhost:${PORT}`);
  const path = url.pathname;

  if (path.endsWith("/beta/latest.json") || path.endsWith("/stable/latest.json")) {
    const isBeta = path.includes("beta");
    // 内测先于稳定: the beta channel serves 0.6.0 while the stable one
    // still serves 0.5.0 — the same version lands on beta first.
    const version = isBeta ? "0.6.0" : "0.5.0";
    const notes = isBeta ? "T 4.5 mock beta release" : "T 4.5 mock stable release";

    if (MODE === "empty") {
      response.writeHead(204).end();
      return;
    }
    if (MODE === "broken") {
      // 敌对: a manifest with the required fields broken.
      response.writeHead(200, { "Content-Type": "application/json" });
      response.end('{"version": "not-a-version", "platforms": null}');
      return;
    }
    const key = isBeta ? beta : stable;
    const body = renderManifest(key, version, notes, MODE === "badsig" ? "badsig" : undefined);
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end(body);
    return;
  }

  if (path.startsWith("/pkg/")) {
    response.writeHead(200, { "Content-Type": "application/octet-stream" });
    response.end(PACKAGE);
    return;
  }

  if (path === "/healthz") {
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end(
      JSON.stringify({
        betaPubkey: beta.pubkeyBase64(),
        stablePubkey: stable.pubkeyBase64(),
      }),
    );
    return;
  }

  response.writeHead(404).end();
});

server.listen(PORT, "127.0.0.1", () => {
  console.log(JSON.stringify({ port: PORT, mode: MODE }));
});

// Keep the process alive until killed; the tests own the lifecycle.
setInterval(() => {}, 60_000);

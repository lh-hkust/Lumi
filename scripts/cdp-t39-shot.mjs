/**
 * Drive the T 3.9 recovery flows via CDP and capture the L4 evidence
 * (scripts/cdp-library-shot.mjs's pattern, with the T 3.9 fixtures).
 *
 * Usage:
 *   node scripts/cdp-t39-shot.mjs <scenario> <output-dir>
 * Scenarios:
 *   j6 — the whole journey: the welcome fork (恢复 / 全新开始) → the
 *        restore report (counts + bad-line numbers + the missing list
 *        + the redownload switch) → the restored browse → the verify
 *        report (missing + orphan) → the disposal actions (登记孤儿 +
 *        补下缺失).
 *
 * Requires the app running under the fixture lane with WebView2 CDP
 * and a FRESH app data dir (the restore scenario needs the empty
 * library + the seeded manifest — the seed skips otherwise):
 *
 *   # with the app closed, move the existing data dir aside first:
 *   #   %APPDATA%\com.lumicatch.app  →  com.lumicatch.app.bak-t39
 *   LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_RESTORE_SEED=1
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const scenario = process.argv[2];
const outputDir = process.argv[3];
if (!scenario || !outputDir) {
  console.error("usage: node scripts/cdp-t39-shot.mjs <j6> <output-dir>");
  process.exit(1);
}
const CDP_HTTP = "http://127.0.0.1:9559/json";
const fs = await import("node:fs");
const path = await import("node:path");

/** Finds the main window's page target. */
async function pageWsUrl() {
  const response = await fetch(CDP_HTTP);
  const targets = await response.json();
  const page = targets.find((target) => target.type === "page");
  if (!page) throw new Error("no page target on the CDP endpoint");
  return page.webSocketDebuggerUrl;
}

const ws = new WebSocket(await pageWsUrl());
let nextId = 1;
const pending = new Map();
ws.addEventListener("message", (event) => {
  const data = JSON.parse(event.data);
  if (data.id && pending.has(data.id)) {
    const { resolve, reject } = pending.get(data.id);
    pending.delete(data.id);
    if (data.error) reject(new Error(JSON.stringify(data.error)));
    else resolve(data);
  }
});
function send(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}
async function evalExpr(expression) {
  const answer = await send("Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
  });
  if (answer.result?.exceptionDetails) {
    throw new Error(JSON.stringify(answer.result.exceptionDetails));
  }
  return answer.result?.result?.value;
}
async function screenshot(name) {
  const file = path.join(outputDir, name);
  const answer = await send("Page.captureScreenshot", { format: "png" });
  if (!answer.result?.data) throw new Error(`no screenshot data for ${name}`);
  fs.writeFileSync(file, Buffer.from(answer.result.data, "base64"));
  console.log(`[shot] ${file}`);
}
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits until the page predicate holds (polling 300ms). */
async function waitFor(description, predicateSource, timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if ((await evalExpr(predicateSource)) === true) return;
    await sleep(300);
  }
  throw new Error(`timeout waiting for: ${description}`);
}

/** Clicks the first element matching the selector. */
async function click(selector) {
  const answer = await evalExpr(
    `(() => { const el = document.querySelector(${JSON.stringify(selector)});` +
      " if (!el) return 'missing'; el.click(); return 'ok'; })()",
  );
  if (answer !== "ok") throw new Error(`cannot click ${selector}: ${answer}`);
}

await new Promise((resolve) => ws.addEventListener("open", resolve));
await send("Runtime.enable");
await send("Page.enable");

// The app shell must be up (the browse section renders — the seeded
// empty library shows the guidance, which is the fork's premise).
await waitFor(
  "the app shell",
  "document.querySelector('[data-browse-count]') !== null",
  60000,
);

if (scenario === "j6") {
  // — J6 step 1: the first-launch welcome fork (检测到已有收藏目录) —
  await waitFor(
    "the welcome fork",
    "document.querySelector('[data-restore-dialog]') !== null && " +
      "document.body.innerText.includes('检测到已有收藏目录')",
    30000,
  );
  await screenshot("t39-welcome-fork.png");

  // — J6 steps 2–3: the restore → the report (counts, bad lines,
  //    missing list, the redownload switch) —
  await click('[data-restore-confirm]');
  await waitFor(
    "the restore report",
    "document.querySelector('[data-restore-report]') !== null && " +
      "document.querySelector('[data-restore-bad-lines]') !== null && " +
      "document.querySelector('[data-restore-missing]') !== null && " +
      "document.querySelector('[data-restore-redownload]') !== null",
    30000,
  );
  const reportText = await evalExpr("document.body.innerText");
  if (!reportText.includes("已导入 6 条")) throw new Error("expected 6 imported works");
  if (!reportText.includes("行号：3, 6")) throw new Error("expected bad lines 3, 6");
  await screenshot("t39-restore-report.png");

  // — J6 step 4: 完成 → the browse re-queries (空态消失) —
  await click('[data-restore-done]');
  await waitFor(
    "the restored browse",
    "(() => { const el = document.querySelector('[data-browse-count]'); " +
      "return el !== null && el.textContent.includes('6'); })()",
    30000,
  );
  await sleep(800); // let the first covers land
  await screenshot("t39-browse-restored.png");

  // — FR-LB-08: the toolbar's 对账 → the report (missing + orphan) —
  await click('[data-verify-entry]');
  await waitFor(
    "the verify report",
    "document.querySelector('[data-verify-dialog]') !== null && " +
      "document.querySelector('[data-verify-missing]') !== null && " +
      "document.querySelector('[data-verify-orphans]') !== null",
    30000,
  );
  const verifyText = await evalExpr("document.body.innerText");
  if (!verifyText.includes("缺失（有记录无文件，2）")) throw new Error("expected 2 missing entries");
  if (!verifyText.includes("孤儿（有文件无记录，1）")) throw new Error("expected 1 orphan group");
  await screenshot("t39-verify-report.png");

  // — the disposal actions: 登记孤儿 (the badge lands) + 补下缺失
  //    (the switch-write notice) —
  await click('[data-verify-register]');
  await waitFor(
    "the orphan registered",
    "document.querySelector('[data-verify-registered]') !== null",
    30000,
  );
  await click('[data-verify-redownload]');
  await waitFor(
    "the redownload notice",
    "document.querySelector('[data-verify-redownload-notice]') !== null",
    30000,
  );
  await sleep(400);
  await screenshot("t39-disposal.png");
  console.log("[j6] captured the full recovery journey");
} else {
  throw new Error(`unknown scenario: ${scenario}`);
}

ws.close();

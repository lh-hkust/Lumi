/**
 * Drive the T 2.6 J2 batch creation card via CDP and capture the L4
 * evidence (scripts/cdp-library-shot.mjs's pattern: dynamic target
 * discovery, native React value setters for the controlled inputs).
 *
 * Usage:
 *   node scripts/cdp-batch-shot.mjs <output-dir>
 *
 * Captures:
 *   batch-author-card.png      — the author info card + the three mode
 *                                tabs (J2 steps 1–2)
 *   batch-author-e2-greyed.png — the private author: likes/collections
 *                                tabs greyed with their reasons (J2-E2)
 *   batch-advanced-drawer.png  — the advanced options drawer expanded,
 *                                the naming preview included (J2 step 3)
 *   batch-create-toast.png     — the create's toast + the tasks link
 *                                (J2 step 4, IA-01)
 *   batch-tasks-link.png       — the link's landing (the tasks route)
 *   batch-variant-card.png     — a 合集 link: the variant header + the
 *                                single posts-semantics mode tab
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 *
 * Each capture drives the real chain: the mount effect's ?preview=
 * auto-drive pastes the fixture link, the J1 preview refuses it with
 * the batch-scope code, the bar routes into the probe, and the create
 * starts a real run over the fixture listings (loopback media).
 */
const outputDir = process.argv[2];
if (!outputDir) {
  console.error("usage: node scripts/cdp-batch-shot.mjs <output-dir>");
  process.exit(1);
}
const CDP_HTTP = "http://127.0.0.1:9559/json";
const fs = await import("node:fs");
const path = await import("node:path");

fs.mkdirSync(outputDir, { recursive: true });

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

/** Full page load onto the ?preview= auto-drive (the deterministic paste). */
async function driveFixtureLink(url) {
  await evalExpr(
    "window.location.href = 'http://localhost:1420/?preview=' + encodeURIComponent(" +
      JSON.stringify(url) +
      ")",
  );
}

await new Promise((resolve) => ws.addEventListener("open", resolve));
await send("Runtime.enable");
await send("Page.enable");

// The app shell must be up before any capture.
await waitFor("the app shell", "document.readyState === 'complete'", 60000);

// ---------------------------------------------------------------------------
// J2 steps 1–2: the author info card + the three mode tabs
// ---------------------------------------------------------------------------
await driveFixtureLink("https://fixture.local/author/demo");
await waitFor(
  "the author card",
  "(() => { const card = document.querySelector('[data-batch-card]');" +
    " return card !== null && card.innerText.includes('fixture 作者'); })()",
);
await waitFor(
  "the three mode tabs",
  "document.querySelectorAll('[data-batch-tab]').length === 3",
);
await sleep(600);
await screenshot("batch-author-card.png");

// ---------------------------------------------------------------------------
// J2-E2: the private author — likes/collections greyed with reasons
// ---------------------------------------------------------------------------
await driveFixtureLink("https://fixture.local/author/private");
await waitFor(
  "the E2 greyed tabs",
  "(() => { const likes = document.querySelector('[data-batch-tab=\"author_likes\"]');" +
    " return likes !== null && likes.disabled; })()",
);
await waitFor(
  "the refusal reasons",
  "document.body.innerText.includes('对方未公开该列表')",
);
await sleep(400);
await screenshot("batch-author-e2-greyed.png");

// ---------------------------------------------------------------------------
// J2 step 3: the advanced options drawer (naming preview included)
// ---------------------------------------------------------------------------
await driveFixtureLink("https://fixture.local/author/demo");
await waitFor("the author card", "document.querySelector('[data-batch-card]') !== null");
await evalExpr("document.querySelector('[data-batch-advanced]').click()");
// The naming preview is the engine's read-only IPC — a debounce plus the
// call, then the code block renders.
await waitFor(
  "the naming preview",
  "(() => { const naming = document.querySelector('[data-batch-naming]');" +
    " return naming !== null && naming.querySelector('code') !== null; })()",
);
// The count cap and the time range: representative edits so the drawer
// screenshot carries real values.
await evalExpr(`(() => {
  const cap = document.querySelector('[data-batch-naming]')?.parentElement
    ?.querySelector('input[type="number"]');
  if (cap) {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(cap, '50');
    cap.dispatchEvent(new Event('input', { bubbles: true }));
  }
  const dates = document.querySelectorAll('[data-batch-naming]')?.length
    ? document.querySelectorAll('input[type="date"]')
    : [];
  if (dates[0]) {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(dates[0], '2024-12-01');
    dates[0].dispatchEvent(new Event('input', { bubbles: true }));
  }
  return 'ok';
})()`);
await sleep(700);
// The drawer's tail (count cap + naming preview) sits below the fold
// in the 640px window — scroll it into the viewport before the shot.
await evalExpr(
  "document.querySelector('[data-batch-naming]')?.scrollIntoView({ block: 'nearest' })",
);
await sleep(200);
await screenshot("batch-advanced-drawer.png");

// ---------------------------------------------------------------------------
// J2 step 4: the create — the toast + the tasks link (IA-01)
// ---------------------------------------------------------------------------
await evalExpr("document.querySelector('[data-batch-create]').click()");
await waitFor(
  "the create toast",
  "document.body.innerText.includes('已创建归档任务')",
);
await sleep(400);
await screenshot("batch-create-toast.png");

// The link's landing: the create toast's 查看任务 action routes to
// /tasks. Targeted by its own text (a batch run completing meanwhile
// stacks its own toast — first-match queries are not deterministic).
let clicked = "missing";
for (let attempt = 0; attempt < 3 && clicked !== "ok"; attempt++) {
  clicked = await evalExpr(
    "(() => { const created = [...document.querySelectorAll('[role=\"status\"]')]" +
      ".find((toast) => toast.innerText.includes('已创建归档任务'));" +
      " const link = created?.querySelector('button');" +
      " if (!link) return 'missing'; link.click(); return 'ok'; })()",
  );
  if (clicked !== "ok") await sleep(300);
}
if (clicked !== "ok") throw new Error("the create toast's tasks link was not clickable");
await waitFor(
  "the tasks route",
  "window.location.hash.includes('/tasks')",
);
await sleep(600);
await screenshot("batch-tasks-link.png");

// ---------------------------------------------------------------------------
// The variant link: the collection card (single posts-semantics mode)
// ---------------------------------------------------------------------------
await driveFixtureLink("https://fixture.local/collection/demo");
await waitFor(
  "the variant card",
  "(() => { const card = document.querySelector('[data-batch-card]');" +
    " return card !== null && document.querySelectorAll('[data-batch-tab]').length === 1; })()",
);
await sleep(400);
await screenshot("batch-variant-card.png");

console.log("[batch] all captures done");
ws.close();

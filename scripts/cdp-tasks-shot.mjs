/**
 * Drive the T 2.7 task center via CDP and capture the L4 evidence
 * (scripts/cdp-library-shot.mjs's pattern: dynamic target discovery,
 * the ?preview= auto-drive, native React value setters where inputs
 * need them).
 *
 * Usage:
 *   node scripts/cdp-tasks-shot.mjs <output-dir> <scenario>
 *
 * Scenarios:
 *   active     — a real J2 create over the fixture lane (trickling
 *                media holds the run mid-flight): the active row with
 *                its counters, current action, and cancel; then the
 *                history section + failure reasons over the seeded
 *                rows and the 1000-row scroll perf probe.
 *   backingoff — same drive under the rate-limit injection: the J2-E
 *                row (平台限流，自动退避中…预计 mm:ss, local countdown).
 *   empty      — no seed, no runs: the empty state + its button.
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 * (for the history/perf probe add LUMICATCH_DEV_TASK_SEED=1000; for
 * the backing-off scenario LUMICATCH_DEV_FIXTURE_RATE_LIMIT=1)
 */
const outputDir = process.argv[2];
const scenario = process.argv[3] ?? "active";
if (!outputDir) {
  console.error("usage: node scripts/cdp-tasks-shot.mjs <output-dir> [active|backingoff|empty]");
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

/** Full page load onto a URL. */
async function navigate(url) {
  await evalExpr(`window.location.href = ${JSON.stringify(url)}`);
}

await new Promise((resolve) => ws.addEventListener("open", resolve));
await send("Runtime.enable");
await send("Page.enable");
await waitFor("the app shell", "document.readyState === 'complete'", 60000);

// ---------------------------------------------------------------------------
// The shared drive: a real J2 create over the fixture lane, then the
// tasks route with its rows.
// ---------------------------------------------------------------------------
async function driveCreateAndOpenTasks() {
  navigate(
    "http://localhost:1420/?preview=" +
      encodeURIComponent("https://fixture.local/author/demo"),
  );
  await waitFor(
    "the author card",
    "(() => { const card = document.querySelector('[data-batch-card]');" +
      " return card !== null && card.innerText.includes('fixture 作者'); })()",
  );
  await waitFor(
    "the three mode tabs",
    "document.querySelectorAll('[data-batch-tab]').length === 3",
  );
  await evalExpr("document.querySelector('[data-batch-create]').click()");
  // IA-01: the create resolves into the task-created toast; the run is
  // executing (the trickling media holds it mid-flight).
  await waitFor(
    "the task-created toast",
    "document.body.innerText.includes('已创建归档任务')",
  );
  navigate("http://localhost:1420/#/tasks");
}

if (scenario === "empty") {
  navigate("http://localhost:1420/#/tasks");
  await waitFor(
    "the tasks empty state",
    "document.body.innerText.includes('还没有任务——粘贴一个链接试试')",
  );
  await waitFor(
    "the focus action",
    "document.querySelector('[data-tasks-empty-action]') !== null",
  );
  await sleep(400);
  await screenshot("tasks-empty.png");
  console.log("[empty] captured the task center's empty state");
} else if (scenario === "backingoff") {
  await driveCreateAndOpenTasks();
  // The J2-E row: the run's first page fetch hit the injected limit —
  // the row renders the backoff copy with the local countdown.
  await waitFor(
    "the backing-off row",
    "document.body.innerText.includes('平台限流，自动退避中')",
  );
  await waitFor(
    "the countdown's mm:ss",
    "(() => document.body.innerText.includes('预计 00:') ||" +
      " document.body.innerText.includes('预计 01:'))()",
  );
  await sleep(600);
  await screenshot("tasks-backing-off.png");
  console.log("[backingoff] captured the J2-E backing-off row + countdown");
} else if (scenario === "active") {
  await driveCreateAndOpenTasks();
  await waitFor(
    "the active section",
    "document.querySelector('[data-tasks-active]') !== null",
  );
  await waitFor(
    "the active row's counters",
    "document.querySelector('[data-task-counts]') !== null &&" +
      " document.querySelector('[data-task-counts]').innerText.includes('已发现')",
  );
  await waitFor(
    "the current action",
    "document.querySelector('[data-task-action]') !== null",
  );
  // The trickling media holds the run downloading — the row keeps its
  // live current action for the shot.
  await sleep(600);
  await screenshot("tasks-active-run.png");
  console.log("[active] captured the in-progress row (counters + action)");

  // — the seeded history: failure reasons, states, the 1000 rows —
  await waitFor(
    "the history section with the seed",
    "(() => { const history = document.querySelector('[data-tasks-history]');" +
      " return history !== null; })()",
    90000,
  );
  await waitFor(
    "a failure reason on a history row",
    "document.querySelector('[data-task-failure]') !== null",
  );
  await sleep(800);
  await screenshot("tasks-history-failures.png");
  console.log("[history] captured the history section + failure reasons");

  // — the live performance probe: scroll fps + mounted rows (the
  //    T 2.8 pattern) —
  const perf = await evalExpr(`(async () => {
    const scroller = document.querySelector('[data-tasks-scroll]');
    if (!scroller) return { error: 'no scroller' };
    scroller.scrollTop = 0;
    await new Promise((resolve) => requestAnimationFrame(resolve));
    // The baseline first: the display's own frame rate without any
    // scrolling.
    let baseFrames = 0;
    const baseStart = performance.now();
    await new Promise((resolve) => {
      const loop = () => {
        baseFrames += 1;
        if (performance.now() - baseStart < 1000) requestAnimationFrame(loop);
        else resolve();
      };
      requestAnimationFrame(loop);
    });
    const baselineFps = baseFrames;
    const start = performance.now();
    let frames = 0;
    let maxRows = 0;
    await new Promise((resolve) => {
      const loop = (now) => {
        frames += 1;
        scroller.scrollTop += 1400;
        maxRows = Math.max(maxRows, document.querySelectorAll('[data-tasks-scroll] [data-vrow]').length);
        if (now - start < 2000) requestAnimationFrame(loop);
        else resolve();
      };
      requestAnimationFrame(loop);
    });
    return {
      fps: Math.round((frames / (performance.now() - start)) * 1000),
      baselineFps,
      maxMountedRows: maxRows,
      domNodes: document.getElementsByTagName('*').length,
      scrolledPx: Math.round(scroller.scrollTop),
    };
  })()`);
  console.log("[perf]", JSON.stringify(perf));

  // — the retry surface: a seeded partial row's failed item —
  const retry = await evalExpr(`(async () => {
    const scroller = document.querySelector('[data-tasks-scroll]');
    if (!scroller) return { error: 'no scroller' };
    // Find a history row whose stats line carries a failure count and
    // expand it (the seeded partial runs carry failed items).
    const rows = Array.from(document.querySelectorAll('[data-tasks-scroll] [data-task-run]'));
    const partialRow = rows.find((row) => row.innerText.includes('失败'));
    if (!partialRow) return { error: 'no partial row in view' };
    partialRow.querySelector('[data-task-expand]').click();
    await new Promise((resolve) => setTimeout(resolve, 600));
    const items = document.querySelectorAll('[data-tasks-scroll] [data-task-item]').length;
    const retryButtons = document.querySelectorAll('[data-tasks-scroll] [data-task-retry]').length;
    const sample = partialRow.innerText.slice(0, 200);
    return { items, retryButtons, sample };
  })()`);
  console.log("[retry surface]", JSON.stringify(retry));
  await sleep(300);
  await screenshot("tasks-retry-surface.png");

  // The row-update probe: one memoized row re-render while scrolled
  // (IA-03's partial-update contract, live): flip a row's detail
  // expansion and count the mounted rows that re-rendered — the mount
  // set stays bounded (no whole-table remount).
  const partial = await evalExpr(`(async () => {
    const scroller = document.querySelector('[data-tasks-scroll]');
    if (!scroller) return { error: 'no scroller' };
    const before = document.querySelectorAll('[data-tasks-scroll] [data-task-run]').length;
    const expand = document.querySelector('[data-tasks-scroll] [data-task-expand]');
    if (!expand) return { error: 'no expand button in view' };
    expand.click();
    await new Promise((resolve) => setTimeout(resolve, 600));
    const after = document.querySelectorAll('[data-tasks-scroll] [data-task-run]').length;
    const items = document.querySelectorAll('[data-tasks-scroll] [data-task-item]').length;
    return { before, after, items };
  })()`);
  console.log("[partial-update]", JSON.stringify(partial));
  await screenshot("tasks-history-expanded.png");

  fs.writeFileSync(
    path.join(outputDir, "perf-report.json"),
    JSON.stringify({ perf, retrySurface: retry, partialUpdate: partial }, null, 2),
  );
  console.log("[active] all captures done");
} else {
  throw new Error(`unknown scenario: ${scenario}`);
}

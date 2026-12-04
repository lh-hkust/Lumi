/**
 * Drive the T 2.8 library browse via CDP and capture the L4 evidence
 * (scripts/cdp-journey-test.mjs's pattern, with dynamic target
 * discovery instead of the frozen page id).
 *
 * Usage:
 *   node scripts/cdp-library-shot.mjs <scenario> <output-dir>
 * Scenarios:
 *   empty  — the first-run empty library (no seed run)
 *   browse — the seeded run: grid / list / filter+search / no-results /
 *            the auto-refresh after a fixture collect, plus the live
 *            performance report (scroll fps + mounted rows + the
 *            query_library latency over 1000 entries)
 *   auto   — just the auto-refresh capture (re-runnable on its own:
 *            the collect URL is always fresh, the count is read live)
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 [LUMICATCH_DEV_LIBRARY_SEED=1000]
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const scenario = process.argv[2];
const outputDir = process.argv[3];
if (!scenario || !outputDir) {
  console.error("usage: node scripts/cdp-library-shot.mjs <empty|browse|auto> <output-dir>");
  process.exit(1);
}
const CDP_HTTP = "http://127.0.0.1:9559/json";
const fs = await import("node:fs");
const path = await import("node:path");

/** The current count as a number, or null when the element is absent. */
const COUNT_EXPR =
  "(() => { const el = document.querySelector('[data-browse-count]');" +
  " return el === null ? null : Number(el.textContent.replace(/[^0-9]/g, '')); })()";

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

/** Sets a React-controlled <input> through the native value setter. */
async function setInput(selector, value) {
  await evalExpr(
    "(() => { const input = document.querySelector(" +
      JSON.stringify(selector) +
      "); if (!input) return 'missing input';" +
      " const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;" +
      " setter.call(input, " +
      JSON.stringify(value) +
      "); input.dispatchEvent(new Event('input', { bubbles: true })); return 'ok'; })()",
  );
}

/** Sets a React-controlled <select> through the native value setter. */
async function setSelect(selector, value) {
  await evalExpr(
    "(() => { const select = document.querySelector(" +
      JSON.stringify(selector) +
      "); if (!select) return 'missing select';" +
      " const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;" +
      " setter.call(select, " +
      JSON.stringify(value) +
      "); select.dispatchEvent(new Event('change', { bubbles: true })); return 'ok'; })()",
  );
}

await new Promise((resolve) => ws.addEventListener("open", resolve));
await send("Runtime.enable");
await send("Page.enable");

// The app shell must be up and the browse section rendered.
await waitFor(
  "the app shell",
  "document.querySelector('[data-browse-count]') !== null",
  60000,
);

if (scenario === "empty") {
  await waitFor("the empty-library guidance", "document.body.innerText.includes('收藏库还是空的')");
  await screenshot("library-browse-empty.png");
  console.log("[empty] captured the first-run empty library");
} else if (scenario === "browse") {
  // — grid: the seeded 1000 entries, most-recent-first —
  await waitFor(
    "the seeded count",
    "(() => { const count = " + COUNT_EXPR + "; return count !== null && count >= 1000; })()",
    90000,
  );
  await sleep(1200); // let the first covers land
  await screenshot("library-browse-grid.png");

  // — the live performance probe: scroll fps + the mounted row count —
  const perf = await evalExpr(`(async () => {
    const scroller = document.querySelector('[data-browse-scroll]');
    if (!scroller) return { error: 'no scroller' };
    scroller.scrollTop = 0;
    await new Promise((resolve) => requestAnimationFrame(resolve));
    const start = performance.now();
    let frames = 0;
    let maxRows = 0;
    await new Promise((resolve) => {
      const loop = (now) => {
        frames += 1;
        scroller.scrollTop += 1400;
        maxRows = Math.max(maxRows, document.querySelectorAll('[data-vrow]').length);
        if (now - start < 2000) requestAnimationFrame(loop);
        else resolve();
      };
      requestAnimationFrame(loop);
    });
    return {
      fps: Math.round((frames / (performance.now() - start)) * 1000),
      maxMountedRows: maxRows,
      domNodes: document.getElementsByTagName('*').length,
      images: document.querySelectorAll('[data-browse-scroll] img').length,
    };
  })()`);
  console.log("[perf]", JSON.stringify(perf));

  // — the query latency probe (the Rust side, live over 1000 entries) —
  const latency = await evalExpr(`(async () => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const query = { platform: null, author_id: null, mode: null, media_type: null,
                    search: '海雾灯塔', offset: 0, limit: 200 };
    const start = performance.now();
    const page = await invoke('query_library', { query });
    const elapsed = performance.now() - start;
    return { elapsedMs: Math.round(elapsed * 10) / 10, total: page.total,
             returned: page.entries.length };
  })()`);
  console.log("[query]", JSON.stringify(latency));

  // — list view —
  await evalExpr(`document.querySelector('[data-browse-view="list"]').click()`);
  await sleep(600);
  await screenshot("library-browse-list.png");
  await evalExpr(`document.querySelector('[data-browse-view="grid"]').click()`);
  await sleep(400);

  // — filter + search stacked (author + the seeded keyword) —
  await setSelect('[data-browse-filter="author"]', "seed-author-0");
  await sleep(600);
  await setInput('[data-browse-search="true"]', "海雾灯塔");
  await sleep(1000);
  const stacked = await evalExpr(
    "document.querySelector('[data-browse-count]').textContent",
  );
  console.log("[stacked count]", stacked);
  await screenshot("library-browse-filter-search.png");

  // — no-results (FR-LB-05-A1: the search no-hit guidance) —
  await setInput('[data-browse-search="true"]', "不存在的关键词-xyz");
  await waitFor("the no-results guidance", "document.body.innerText.includes('没有匹配的作品')");
  await screenshot("library-browse-no-results.png");

  await runAutoRefresh({ perf, latency, stackedCount: stacked });
  console.log("[browse] all captures done");
} else if (scenario === "auto") {
  await runAutoRefresh({});
  console.log("[auto] capture done");
} else {
  throw new Error(`unknown scenario: ${scenario}`);
}

/**
 * The auto-refresh capture: clears the narrowing, reads the count,
 * navigates to a fresh fixture collect URL (the page's mount effect
 * drives preview → collect), and waits for the count to grow by one —
 * the library_entry_created batch refresh landing the new card at the
 * top. Every DOM read is null-safe: the page reloads mid-flow.
 */
async function runAutoRefresh(report) {
  await setInput('[data-browse-search="true"]', "");
  await setSelect('[data-browse-filter="author"]', "all");
  await sleep(900);
  const before = await evalExpr(COUNT_EXPR);
  if (before === null) throw new Error("the count element vanished before the collect");
  const stamp = Date.now();
  await evalExpr(
    "window.location.href = 'http://localhost:1420/?collect=' +" +
      " encodeURIComponent('https://fixture.local/video/auto-" +
      stamp +
      "')",
  );
  await waitFor(
    `the auto-refresh (count ${before} -> ${before + 1})`,
    "(() => { const count = " + COUNT_EXPR + "; return count === " + (before + 1) + "; })()",
    90000,
  );
  await sleep(1000);
  const firstCard = await evalExpr(
    "(() => document.querySelector('[data-browse-scroll] [data-vrow=\"0\"]')?.innerText || '')()",
  );
  console.log("[auto-refresh] first card:", JSON.stringify(firstCard.slice(0, 120)));
  await screenshot("library-browse-auto-refresh.png");
  fs.writeFileSync(
    path.join(outputDir, "perf-report.json"),
    JSON.stringify(
      {
        ...report,
        autoRefresh: { before, after: before + 1, firstCard: firstCard.slice(0, 200) },
      },
      null,
      2,
    ),
  );
}

ws.close();

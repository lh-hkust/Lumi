/**
 * Drive the T 3.5 J7 surfaces via CDP and capture the L4 evidence
 * (scripts/cdp-t34-shot.mjs's pattern, with the T 3.5 dev lanes): the
 * account cards' following-list entries, the selection dialog's
 * walk — the FB-02 skeleton, the paged grid, the checked set with the
 * bottom floating bar — the expanded tasks' N rows on the task page,
 * and the A2 lane's banner over the retained first page.
 *
 * Usage:
 *   node scripts/cdp-t35-shot.mjs <output-dir>
 *
 * The walk (six captures):
 *   1. t35-accounts-following-entry.png — the accounts page: the two
 *                                        fixture cards' 关注列表 entries
 *                                        beside the J3 pair
 *   2. t35-following-skeleton.png       — J7 step 1 in flight: the FB-02
 *                                        pulse-card skeleton (the
 *                                        fixture's first page answers
 *                                        after a short delay)
 *   3. t35-following-grid.png           — the first page landed: the
 *                                        头像/昵称/简介 cards + the search
 *                                        box + the load-more control
 *   4. t35-following-selected.png       — J7 step 3: three authors
 *                                        checked (one on page 1, two on
 *                                        page 2) + the floating bar
 *                                        "已选 3 个 · 创建归档任务"
 *   5. t35-tasks-n-rows.png             — J7 step 4: the task page with
 *                                        N=3 rows (the authors' names)
 *                                        + the "已创建 3 个任务" notice
 *   6. t35-following-login-expired.png  — J7-E/A2: the expiring
 *                                        account's second page fails —
 *                                        the banner over the RETAINED
 *                                        first page (and a kept check)
 *
 * Requires the app running under the T 3.5 fixture lane with WebView2
 * CDP (this script hosts the mock session probe the lane needs —
 * the fake fixture cookies must pass the before-use inspection):
 *   LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_FOLLOWING_SEED=2
 *   LUMICATCH_PROBE_URL=http://localhost:5179/probe
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const outputDir = process.argv[2];
if (!outputDir) {
  console.error("usage: node scripts/cdp-t35-shot.mjs <output-dir>");
  process.exit(1);
}
const CDP_HTTP = "http://127.0.0.1:9559/json";
const PROBE_PORT = 5179;
const fs = await import("node:fs");
const path = await import("node:path");
const http = await import("node:http");

// ---------------------------------------------------------------------------
// The mock session probe (the t 3.2 dev lane's pattern): answers valid
// for every cookie set, so the fixture accounts' obviously-fake cookies
// pass the before-use inspection (LUMICATCH_PROBE_URL points here).
// Bound dual-stack (no host argument) — the probe client's "localhost"
// resolution may prefer either stack.
// ---------------------------------------------------------------------------
http
  .createServer((request, response) => {
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end('{"status_code": 0, "user_info": {"uid": "42"}}');
  })
  .listen(PROBE_PORT);

// ---------------------------------------------------------------------------
// The CDP driver (cdp-t34-shot.mjs's pattern).
// ---------------------------------------------------------------------------

/** Finds the main window's page target. */
async function pageWsUrl() {
  const response = await fetch(CDP_HTTP);
  const targets = await response.json();
  const page = targets.find((target) => target.type === "page");
  if (!page) throw new Error("no page target on the CDP endpoint");
  return page.webSocketDebuggerUrl;
}

const ws = new WebSocket(await pageWsUrl());
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", () => reject(new Error("the CDP socket failed")), {
    once: true,
  });
});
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

/** Waits until the page predicate holds (polling 100ms — the skeleton
 *  window is ~600ms, so the poll must outrun it). */
async function waitFor(description, predicateSource, timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if ((await evalExpr(predicateSource)) === true) return;
    await sleep(100);
  }
  throw new Error(`timeout waiting for: ${description}`);
}

/** Navigates through the app's hash router (the nav link's real href). */
async function navigate(hash) {
  await evalExpr(
    `(() => { const link = document.querySelector('a[href="#${hash}"]');` +
      " if (!link) return 'missing nav link'; link.click(); return 'ok'; })()",
  );
}

fs.mkdirSync(outputDir, { recursive: true });

// — 1. the accounts page: the J7 entries on the two fixture cards —
await navigate("/accounts");
await waitFor("the account cards", `document.querySelector('[data-account-card]') !== null`);
await waitFor(
  "two seeded fixture accounts with their following entries enabled",
  `(() => {
     const fixtures = [...document.querySelectorAll('[data-account-platform="fixture"]')];
     if (fixtures.length !== 2) return false;
     return fixtures.every((card) => {
       const entry = card.querySelector('[data-account-following]');
       return entry !== null && !entry.disabled;
     });
   })()`,
);
await screenshot("t35-accounts-following-entry.png");

// — 2. J7 step 1 in flight: the FB-02 skeleton (the fixture's first
//      page answers after a short delay — poll fast enough to land
//      inside the window) —
await evalExpr(
  `(() => {
     const card = [...document.querySelectorAll('[data-account-card]')].find(
       (card) => card.querySelector('[data-account-label]')?.dataset.accountLabel.includes('关注演示')
         && !card.querySelector('[data-account-label]')?.dataset.accountLabel.includes('失效'),
     );
     card.querySelector('[data-account-following]').click();
     return 'clicked';
   })()`,
);
await waitFor(
  "the FB-02 skeleton",
  `document.querySelector('[data-following-skeleton]') !== null`,
  20000,
);
await screenshot("t35-following-skeleton.png");

// — 3. the first page landed: the author cards + the load-more —
await waitFor(
  "the first page's six author cards",
  `document.querySelectorAll('[data-following-author]').length === 6`,
);
await waitFor(
  "the load-more control showing",
  `document.querySelector('[data-following-load-more]') !== null`,
);
await screenshot("t35-following-grid.png");

// — 4. J7 steps 2–3: load the second page, check three authors (one
//      from page 1 — index 0 — plus two from page 2), the floating
//      bar shows "已选 3 个 · 创建归档任务" —
await evalExpr(
  `(() => { document.querySelector('[data-following-author="fixture-follow-0"]').click(); return 'checked page-1 author'; })()`,
);
await evalExpr(
  `(() => { document.querySelector('[data-following-load-more]').click(); return 'loading more'; })()`,
);
await waitFor(
  "the second page's cards (twelve total)",
  `document.querySelectorAll('[data-following-author]').length === 12`,
);
await evalExpr(
  `(() => {
     document.querySelector('[data-following-author="fixture-follow-6"]').click();
     document.querySelector('[data-following-author="fixture-follow-8"]').click();
     return 'checked two page-2 authors';
   })()`,
);
await waitFor(
  "the floating bar's count and the enabled create",
  `(() => {
     const bar = document.querySelector('[data-following-bar]');
     const create = document.querySelector('[data-following-create]');
     if (!bar || !create) return false;
     return bar.textContent.includes('已选 3 个') && !create.disabled;
   })()`,
);
await screenshot("t35-following-selected.png");

// — 5. J7 step 4: the create — three tasks on the task page (the
//      authors' names as the rows' titles) + the light notice —
await evalExpr(
  `(() => { document.querySelector('[data-following-create]').click(); return 'created'; })()`,
);
await waitFor(
  "the task page's N=3 rows and the created notice",
  `(() => {
     if (document.querySelector('[data-following-created="3"]') === null) return false;
     return document.querySelectorAll('[data-task-run]').length >= 3;
   })()`,
  90000,
);
await screenshot("t35-tasks-n-rows.png");

// — 6. J7-E / A2: the expiring account's second page fails — the
//      banner over the RETAINED first page, a kept check —
await navigate("/accounts");
await waitFor(
  "the accounts page again",
  `document.querySelectorAll('[data-account-platform="fixture"]').length === 2`,
);
await evalExpr(
  `(() => {
     const card = [...document.querySelectorAll('[data-account-card]')].find((card) =>
       card.querySelector('[data-account-label]')?.dataset.accountLabel.includes('关注失效演示'),
     );
     // The expiring card is the second seed (the cookie marker keys
     // the fixture's A2 lane).
     card.querySelector('[data-account-following]').click();
     return 'clicked the expiring account';
   })()`,
);
await waitFor(
  "the expiring account's first page",
  `document.querySelectorAll('[data-following-author]').length === 6`,
);
// Keep a check on the retained page (the selection survives the E).
await evalExpr(
  `(() => { document.querySelector('[data-following-author="fixture-follow-2"]').click(); return 'checked'; })()`,
);
await evalExpr(
  `(() => { document.querySelector('[data-following-load-more]').click(); return 'loading the doomed page'; })()`,
);
await waitFor(
  "the J7-E banner over the retained grid",
  `(() => {
     if (document.querySelector('[data-following-expired]') === null) return false;
     if (document.querySelectorAll('[data-following-author]').length !== 6) return false;
     return document.querySelector('[data-following-create]').disabled === false;
   })()`,
);
await screenshot("t35-following-login-expired.png");

console.log("[t35] walk complete");

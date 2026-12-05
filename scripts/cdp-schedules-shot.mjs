/**
 * Drive the T 3.8 schedules page via CDP and capture the L4 evidence
 * (scripts/cdp-tasks-shot.mjs's pattern: dynamic target discovery,
 * native React value setters where inputs need them).
 *
 * Usage:
 *   node scripts/cdp-schedules-shot.mjs <output-dir> <scenario>
 *
 * Scenarios:
 *   list   — the seeded schedule list: the rows (name / target badges /
 *            mode / next-run presentation / the enable toggle), one row
 *            expanded with its run history (per-run statistics).
 *   merged — the merged-wait row: the seeded catch-up wave releases
 *            onto the seeded zombie run and coalesces (TSK-03), so the
 *            row renders "上轮进行中，本次已合并" — the production
 *            mechanism, ~31s after the app's start.
 *   edit   — the edit dialog (FR-SC-07): the preset cards + the custom
 *            input; then a below-1h custom value (the save disables
 *            with TSK-01's reason).
 *   j2     — the J2 card's scheduled entry (J5 steps 1–2): the
 *            "定时增量" switch, the mode cards, the presets; then a
 *            below-1h custom value (the save button disables + reason).
 *   empty  — no seed: the empty state + its new button.
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 * (for the seeded scenarios add LUMICATCH_DEV_SCHEDULE_SEED=10)
 */
const outputDir = process.argv[2];
const scenario = process.argv[3] ?? "list";
if (!outputDir) {
  console.error(
    "usage: node scripts/cdp-schedules-shot.mjs <output-dir> [list|merged|edit|j2|empty]",
  );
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

await new Promise((resolve) => ws.addEventListener("open", resolve));
await send("Runtime.enable");
await send("Page.enable");
await waitFor("the app shell", "document.readyState === 'complete'", 60000);

// ---------------------------------------------------------------------------
// The scenarios
// ---------------------------------------------------------------------------

if (scenario === "empty") {
  navigate("http://localhost:1420/#/schedules");
  await waitFor(
    "the schedules empty state",
    "document.body.innerText.includes('创建定时任务，新作品自动归档')",
  );
  await waitFor(
    "the new action",
    "document.querySelector('[data-schedules-empty-action]') !== null",
  );
  await sleep(400);
  await screenshot("schedules-empty.png");
  console.log("[empty] captured the plan page's empty state");
} else if (scenario === "list") {
  navigate("http://localhost:1420/#/schedules");
  await waitFor(
    "the schedule rows",
    "document.querySelectorAll('[data-schedule]').length >= 5",
    90000,
  );
  // The steady faces: a readable mode + a future next-run stamp.
  await waitFor(
    "a mode line",
    "(() => { const mode = document.querySelector('[data-schedule-mode]');" +
      " return mode !== null && mode.innerText.includes('小时'); })()",
  );
  await waitFor(
    "a next-run stamp",
    "document.querySelector('[data-schedule-next]') !== null",
  );
  // The disabled face (TSK-04) — the seeded every-4th row.
  await waitFor(
    "the disabled row's face",
    "document.querySelector('[data-schedule-next=\"disabled\"]') !== null",
  );
  await sleep(600);
  await screenshot("schedules-list.png");
  console.log("[list] captured the schedule rows (mode / next-run / toggle)");

  // — one row expanded: the run history with its per-run statistics —
  await evalExpr(
    "(() => { const expand = document.querySelector('[data-schedule-expand]');" +
      " if (!expand) return 'missing expand'; expand.click(); return 'ok'; })()",
  );
  await waitFor(
    "the run history",
    "document.querySelector('[data-schedule-runs]') !== null",
    90000,
  );
  await waitFor(
    "a run row's statistics",
    "document.querySelector('[data-schedule-run-stats]') !== null",
  );
  await sleep(600);
  await screenshot("schedules-run-history.png");
  console.log("[list] captured the expanded run history (per-run statistics)");
} else if (scenario === "merged") {
  navigate("http://localhost:1420/#/schedules");
  // The seeded merged task: a wall-past projection the startup scan
  // latched; the ~30s catch-up release coalesces onto the seeded
  // zombie run — the row then renders the TSK-03 copy (the production
  // mechanism, hence the generous window).
  await waitFor(
    "the merged-wait row",
    "document.querySelector('[data-schedule-next=\"merged\"]') !== null",
    120000,
  );
  // The running badge rides beside it (A2's as-is presentation input).
  await waitFor("the running badge", "document.querySelector('[data-schedule-running]') !== null");
  await sleep(600);
  await screenshot("schedules-merged.png");
  console.log("[merged] captured the TSK-03 merged-wait row");
} else if (scenario === "edit") {
  navigate("http://localhost:1420/#/schedules");
  await waitFor(
    "the schedule rows",
    "document.querySelectorAll('[data-schedule]').length >= 5",
    90000,
  );
  await evalExpr(
    "(() => { const edit = document.querySelector('[data-schedule-edit]');" +
      " if (!edit) return 'missing edit'; edit.click(); return 'ok'; })()",
  );
  await waitFor(
    "the edit dialog",
    "document.querySelector('[data-schedule-edit-dialog]') !== null",
  );
  await waitFor(
    "the mode cards",
    "document.querySelectorAll('[data-schedule-mode-card]').length === 2",
  );
  await waitFor(
    "the preset cards",
    "document.querySelectorAll('[data-schedule-preset]').length === 4",
  );
  await sleep(500);
  await screenshot("schedules-edit-dialog.png");
  console.log("[edit] captured the edit dialog (mode cards + presets)");

  // — the custom <1h state: the save disables with TSK-01's reason —
  await setInput("[data-schedule-custom]", "0.5");
  await waitFor(
    "the below-floor reason",
    "document.querySelector('[data-schedule-custom-invalid]') !== null",
  );
  await waitFor(
    "the disabled save",
    "(() => { const save = document.querySelector('[data-schedule-edit-save]');" +
      " return save !== null && save.disabled; })()",
  );
  await sleep(400);
  await screenshot("schedules-edit-custom-below-floor.png");
  console.log("[edit] captured the custom below-1h state (disabled save + reason)");
} else if (scenario === "j2") {
  // The J2 card: paste a fixture author link through the preview lane.
  navigate(
    "http://localhost:1420/?preview=" +
      encodeURIComponent("https://fixture.local/author/demo"),
  );
  await waitFor(
    "the author card",
    "(() => { const card = document.querySelector('[data-batch-card]');" +
      " return card !== null && card.innerText.includes('fixture 作者'); })()",
  );
  // J5 step 1: the "定时增量" switch.
  await evalExpr("document.querySelector('[data-batch-schedule-toggle]').click()");
  await waitFor(
    "the schedule picker",
    "document.querySelector('[data-schedule-picker]') !== null",
  );
  await waitFor(
    "the mode cards",
    "document.querySelectorAll('[data-schedule-mode-card]').length === 2",
  );
  // The create action's meaning flipped with the switch.
  await waitFor(
    "the scheduled save label",
    "document.body.innerText.includes('保存为定时任务')",
  );
  await sleep(600);
  await screenshot("schedules-j2-entry.png");
  console.log("[j2] captured the J2 card's scheduled entry (switch + picker)");

  // — the custom <1h state on the J2 card: the save disables with the
  //    reason (the UI half of TSK-01's double restriction) —
  await setInput("[data-batch-card] [data-schedule-custom]", "0.5");
  await waitFor(
    "the below-floor reason",
    "document.querySelector('[data-batch-card] [data-schedule-custom-invalid]') !== null",
  );
  await waitFor(
    "the disabled create",
    "(() => { const create = document.querySelector('[data-batch-create]');" +
      " return create !== null && create.disabled; })()",
  );
  await sleep(400);
  await screenshot("schedules-j2-custom-below-floor.png");
  console.log("[j2] captured the J2 custom below-1h state (disabled save + reason)");
} else {
  throw new Error(`unknown scenario: ${scenario}`);
}

// The CDP socket keeps Node's event loop alive — close it so the
// script exits after the last capture.
ws.close();
process.exit(0);

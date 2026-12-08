/**
 * Drive the T 3.1 accounts page via CDP and capture the L4 evidence
 * (scripts/cdp-library-shot.mjs's pattern, with the T 3.1 fixture
 * lane: LUMICATCH_DEV_ACCOUNT_SEED seeds two same-platform accounts
 * and the mock binding source gives the first one a bound task).
 *
 * Usage:
 *   node scripts/cdp-accounts-shot.mjs <output-dir>
 *
 * The walk (one scenario, four captures — deleting the seeded accounts
 * on the way, which is also the real delete path's end-to-end drive):
 *   1. accounts-list         — the two-account card list (platform
 *                              badge / label / status / audit line)
 *   2. accounts-label-edit   — the inline label edit mid-draft (H1)
 *   3. accounts-delete-confirm — the IA-05 dialog with A2's
 *                              affected-task list
 *   4. accounts-empty        — the empty state after deleting both
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_ACCOUNT_SEED=2
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const outputDir = process.argv[2];
if (!outputDir) {
  console.error("usage: node scripts/cdp-accounts-shot.mjs <output-dir>");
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
// Node's undici WebSocket connects asynchronously — wait for the open
// event before the first send ("Sent before connected").
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", () => reject(new Error("the CDP socket failed to open")), {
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
  const clicked = await evalExpr(
    `(() => { const el = document.querySelector(${JSON.stringify(selector)});` +
      " if (!el) return false; el.click(); return true; })()",
  );
  if (clicked !== true) throw new Error(`missing click target: ${selector}`);
}

/** Clicks the open delete dialog's confirm button (scoped to it). */
async function clickDeleteConfirm() {
  const result = await evalExpr(
    `(() => { const dialog = document.querySelector('[role="dialog"]');` +
      " if (!dialog) return 'missing dialog';" +
      " const buttons = [...dialog.querySelectorAll('button')];" +
      " const confirm = buttons.find((button) => button.textContent.trim() === '删除');" +
      " if (!confirm) return 'missing confirm';" +
      " const disabled = confirm.disabled; confirm.click();" +
      " return disabled ? 'disabled' : 'ok'; })()",
  );
  if (result !== "ok") throw new Error(`confirm click: ${result}`);
}

/** Sets a React-controlled <input> through the native value setter. */
async function setInput(selector, value) {
  const result = await evalExpr(
    "(() => { const input = document.querySelector(" +
      JSON.stringify(selector) +
      "); if (!input) return 'missing input';" +
      " const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;" +
      " setter.call(input, " +
      JSON.stringify(value) +
      "); input.dispatchEvent(new Event('input', { bubbles: true })); return 'ok'; })()",
  );
  if (result !== "ok") throw new Error(`setInput failed on ${selector}: ${result}`);
}

/** Dispatches a keydown on the focused/matched input (React key map). */
async function pressKey(selector, key) {
  const result = await evalExpr(
    "(() => { const input = document.querySelector(" +
      JSON.stringify(selector) +
      "); if (!input) return 'missing input';" +
      ` input.dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(key)}, bubbles: true }));` +
      " return 'ok'; })()",
  );
  if (result !== "ok") throw new Error(`pressKey failed on ${selector}: ${result}`);
}

fs.mkdirSync(outputDir, { recursive: true });

// Navigate to the accounts page (the nav link's real href — the app
// uses hash routing, so the link is `#/accounts`).
await evalExpr(
  `(() => { const link = document.querySelector('a[href="#/accounts"]');` +
    " if (!link) return 'missing nav link'; link.click(); return 'ok'; })()",
);
await waitFor("the account cards", `document.querySelector('[data-account-card]') !== null`);
await waitFor(
  "two seeded accounts",
  `document.querySelectorAll('[data-account-card]').length === 2`,
);
await screenshot("accounts-list.png");

// The label inline edit (H1): open the first card's edit, change the
// draft, capture mid-edit, then cancel back.
await click("[data-account-label-edit]");
await waitFor("the label input", `document.querySelector('[data-account-label-input]') !== null`);
await setInput("[data-account-label-input]", " 个人收藏 ");
await sleep(200);
await screenshot("accounts-label-edit.png");
await pressKey("[data-account-label-input]", "Escape");
await waitFor("the edit closed", `document.querySelector('[data-account-label-input]') === null`);

// The delete confirmation (IA-05 + A2): open the first card's delete,
// the dialog shows the affected task (the fixture binding source),
// capture, then cancel.
await click("[data-account-delete]");
await waitFor(
  "the delete dialog with the affected task",
  `(() => { const dialog = document.querySelector('[role="dialog"]');` +
    " return dialog !== null && dialog.textContent.includes('任务'); })()",
);
await screenshot("accounts-delete-confirm.png");
// Cancel via the dialog's secondary button (the dialog's own footer).
await sleep(500);
await evalExpr(
  `(() => { const dialog = document.querySelector('[role="dialog"]');` +
    " const buttons = [...dialog.querySelectorAll('button')];" +
    " const cancel = buttons.find((button) => button.textContent.trim() === '取消');" +
    " if (!cancel) return 'missing cancel'; cancel.click(); return 'ok'; })()",
);
await waitFor("the dialog closed", `document.querySelector('[role="dialog"]') === null`);

// Delete both seeded accounts through the real IPC flow (the
// end-to-end drive), then capture the empty state. The settle wait +
// bounded retries absorb the Radix dialog's mount animation — a click
// dispatched mid-mount lands on a button whose handler is not yet
// committed.
for (let round = 0; round < 2; round += 1) {
  await click("[data-account-delete]");
  await waitFor("the delete dialog", `document.querySelector('[role="dialog"]') !== null`);
  let landed = false;
  for (let attempt = 0; attempt < 3 && !landed; attempt += 1) {
    await sleep(600);
    await clickDeleteConfirm();
    try {
      await waitFor(
        `the delete #${round + 1} landed (one fewer card)`,
        `document.querySelectorAll('[data-account-card]').length === ${1 - round}`,
        4000,
      );
      landed = true;
    } catch {
      // The confirm landed on an uncommitted button — the dialog is
      // still open and not busy; the retry clicks again.
    }
  }
  if (!landed) throw new Error(`delete #${round + 1} never landed`);
}
await waitFor("the empty state", `document.querySelector('[data-accounts-list]') === null`);
await screenshot("accounts-empty.png");

console.log("[shot] accounts walk complete");
ws.close();

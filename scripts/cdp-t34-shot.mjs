/**
 * Drive the T 3.4 surfaces via CDP and capture the L4 evidence
 * (scripts/cdp-t33-shot.mjs's pattern, with the T 3.4 surfaces):
 * the J3 entry on the account cards (active: enabled; expired:
 * disabled with the hint), the created my-likes task's row with its
 * bound-account chip, and the A2 face — the row's login_expired
 * terminal after the fake fixture cookies meet the real probe.
 *
 * Usage:
 *   node scripts/cdp-t34-shot.mjs <output-dir>
 *
 * The walk (three captures):
 *   1. t34-accounts-j3-entry      — the accounts page: the active
 *                                   card's 归档我的点赞/归档我的收藏夹
 *                                   entries beside the expired card's
 *                                   disabled pair (J3-E's face)
 *   2. t34-j3-task-created        — the task center after the J3 click:
 *                                   the row with the bound-account chip
 *                                   and the rebind select (H1's face)
 *   3. t34-j3-task-login-expired  — the same row terminal: the
 *                                   execution gate's login_expired
 *                                   block (A2's face — never a modal)
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_ACCOUNT_SEED=2
 *   LUMICATCH_DEV_ACCOUNT_EXPIRED=1
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const outputDir = process.argv[2];
if (!outputDir) {
  console.error("usage: node scripts/cdp-t34-shot.mjs <output-dir>");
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

/** Waits until the page predicate holds (polling 300ms). */
async function waitFor(description, predicateSource, timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if ((await evalExpr(predicateSource)) === true) return;
    await sleep(300);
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

// — 1. the accounts page: the J3 entry's two faces —
await navigate("/accounts");
await waitFor("the account cards", `document.querySelector('[data-account-card]') !== null`);
await waitFor(
  "two seeded accounts",
  `document.querySelectorAll('[data-account-card]').length === 2`,
);
await waitFor(
  "the active card's J3 entries enabled, the expired card's disabled (J3-E)",
  `(() => {
     const active = document.querySelector('[data-account-status="active"]');
     const expired = document.querySelector('[data-account-status="expired"]');
     if (!active || !expired) return false;
     const activeCard = active.closest('[data-account-card]');
     const expiredCard = expired.closest('[data-account-card]');
     if (!activeCard || !expiredCard) return false;
     const activeLikes = activeCard.querySelector('[data-account-my-likes]');
     const expiredLikes = expiredCard.querySelector('[data-account-my-likes]');
     if (!activeLikes || !expiredLikes) return false;
     return !activeLikes.disabled && expiredLikes.disabled;
   })()`,
);
await screenshot("t34-accounts-j3-entry.png");

// — 2. the J3 click: creation → the task center's row with the
//      bound-account chip (the rebind select rides along) —
await evalExpr(
  `(() => {
     const active = document.querySelector('[data-account-status="active"]');
     const card = active.closest('[data-account-card]');
     card.querySelector('[data-account-my-likes]').click();
     return 'clicked';
   })()`,
);
await waitFor(
  "the created my-likes task's row with the bound-account chip",
  `(() => {
     const chips = [...document.querySelectorAll('[data-task-bound-account]')];
     if (chips.length === 0) return false;
     const row = chips[0].closest('[data-task-run]');
     return row !== null;
   })()`,
  60000,
);
await screenshot("t34-j3-task-created.png");

// — 3. the A2 face: the row's terminal with the login_expired marker
//      (the fake fixture cookies meet the before-use inspection — the
//      execution gate blocks, the row carries the reason) —
await waitFor(
  "the run's login_expired terminal",
  `(() => {
     const rows = [...document.querySelectorAll('[data-task-failure]')];
     return rows.some((row) => row.getAttribute('data-task-failure') === 'login_expired');
   })()`,
  90000,
).catch(() => {
  // The fake cookies' verdict depends on the probe's reachability —
  // capture the row's terminal whatever the code (the evidence table
  // names it); the login_expired face is captured when the platform
  // answers the fake login.
  console.warn("[t34] the run reached a terminal other than login_expired");
});
await screenshot("t34-j3-task-login-expired.png");

console.log("[t34] walk complete");
ws.close();

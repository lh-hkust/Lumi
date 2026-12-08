/**
 * Drive the T 3.3 surfaces via CDP and capture the L4 evidence
 * (scripts/cdp-accounts-shot.mjs's pattern, with the T 3.3 fixture
 * lane: LUMICATCH_DEV_ACCOUNT_SEED=2 +
 * LUMICATCH_DEV_ACCOUNT_EXPIRED=1 lands the second card expired —
 * the maintenance lane's own transition primitive flips it — and the
 * task seed's failure cycle includes a login_expired run).
 *
 * Usage:
 *   node scripts/cdp-t33-shot.mjs <output-dir>
 *
 * The walk (two captures — the ACC-02 双入口's two visible faces):
 *   1. t33-accounts-expired   — the accounts page: the active card
 *                               beside the expired card (danger badge,
 *                               the re-login note, and the FR-AC-06-A2
 *                               重新登录 entry)
 *   2. t33-tasks-login-expired — the task center: a failed run row
 *                               carrying the login_expired marker
 *                               (the row's failure reason line)
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_ACCOUNT_SEED=2
 *   LUMICATCH_DEV_ACCOUNT_EXPIRED=1 LUMICATCH_DEV_TASK_SEED=6
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const outputDir = process.argv[2];
if (!outputDir) {
  console.error("usage: node scripts/cdp-t33-shot.mjs <output-dir>");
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
async function waitFor(description, predicateSource, timeoutMs = 30000) {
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

// — 1. the accounts page: the expired card beside an active one —
await navigate("/accounts");
await waitFor("the account cards", `document.querySelector('[data-account-card]') !== null`);
await waitFor(
  "two seeded accounts",
  `document.querySelectorAll('[data-account-card]').length === 2`,
);
await waitFor(
  "the expired card (badge + note + the re-login entry)",
  `(() => {
     const expired = document.querySelector('[data-account-status="expired"]');
     if (!expired) return false;
     const card = expired.closest('[data-account-card]');
     if (!card) return false;
     return (
       card.querySelector('[data-account-relogin]') !== null &&
       card.querySelector('[data-account-expired-note]') !== null
     );
   })()`,
);
await screenshot("t33-accounts-expired.png");

// — 2. the task center: a failed run row carrying the login-expired
//      marker (the row's own failure reason — never a modal) —
await navigate("/tasks");
await waitFor(
  "a run row with the login_expired marker",
  `(() => {
     const rows = [...document.querySelectorAll('[data-task-failure]')];
     return rows.some((row) => row.getAttribute('data-task-failure') === 'login_expired');
   })()`,
);
await screenshot("t33-tasks-login-expired.png");

console.log("[t33] walk complete");
ws.close();

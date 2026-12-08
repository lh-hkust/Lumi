/**
 * Drive the T 3.2 accounts flows via CDP and capture the L4 evidence
 * (scripts/cdp-accounts-shot.mjs's pattern, with the T 3.2 dev lanes:
 * LUMICATCH_LOGIN_URL points the login window at this script's hold
 * page — a login that never lands, so the signing-in placeholder
 * stays up; LUMICATCH_PROBE_URL points the paste flow's validation at
 * this script's mock probe, which answers by the pasted session id).
 *
 * Usage:
 *   node scripts/cdp-t32-shot.mjs <output-dir>
 *
 * The walk (J4's key steps + the paste dialog's failure states):
 *   1. t32-login-inflight.png        — J4 step 2: the window is up,
 *                                      the "登录中" placeholder card
 *   2. t32-login-aborted.png         — J4-E: the login window closed
 *                                      (via CDP), no ghost account
 *   3. t32-paste-dialog.png          — the paste dialog (FR-AC-02)
 *   4. t32-paste-error-missing.png   — A2: the missing-fields refusal
 *                                      (sessionid / sessionid_ss)
 *   5. t32-paste-error-invalid.png   — the invalid-session refusal
 *                                      (the mock probe answers
 *                                      login-required)
 *   6. t32-paste-landed.png          — A1: the validated paste lands
 *                                      a real encrypted account
 *                                      (a third card) + the
 *                                      ignored-lines note
 *
 * Requires the app running under the T 3.2 lanes with WebView2 CDP:
 *   LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_ACCOUNT_SEED=2
 *   LUMICATCH_LOGIN_URL=http://localhost:5178/
 *   LUMICATCH_PROBE_URL=http://localhost:5179/probe
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 */
const outputDir = process.argv[2];
if (!outputDir) {
  console.error("usage: node scripts/cdp-t32-shot.mjs <output-dir>");
  process.exit(1);
}
const CDP_HTTP = "http://127.0.0.1:9559/json";
const HOLD_PORT = 5178;
const PROBE_PORT = 5179;
const fs = await import("node:fs");
const path = await import("node:path");
const http = await import("node:http");

// ---------------------------------------------------------------------------
// The script's own servers: the login hold page (no cookies, ever) and
// the mock probe (answers by the pasted session id). Bound dual-stack
// (no host argument) — the WebView's "localhost" resolution may prefer
// either stack, and the page must load for the login window to stay
// healthily in flight (a wedged navigation stalls the WebView2 event
// loop — the whole app).
// ---------------------------------------------------------------------------

http
  .createServer((request, response) => {
    response.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    response.end(
      '<!doctype html><html><head><meta charset="utf-8"><title>Hold</title></head>' +
        '<body style="font-family: system-ui; padding: 2rem"><h1>Hold page</h1>' +
        "<p>No cookies are written here; the login stays in flight.</p></body></html>",
    );
  })
  .listen(HOLD_PORT);

http
  .createServer((request, response) => {
    const cookie = request.headers.cookie ?? "";
    const body = cookie.includes("sessionid=shot-invalid")
      ? '{"status_code": 2483, "status_msg": "请先登录"}'
      : '{"status_code": 0, "user_info": {"uid": "42"}}';
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end(body);
  })
  .listen(PROBE_PORT);

// ---------------------------------------------------------------------------
// The CDP driver (cdp-accounts-shot.mjs's pattern).
// ---------------------------------------------------------------------------

/** Lists the browser's page targets. */
async function pageTargets() {
  const response = await fetch(CDP_HTTP);
  return response.json();
}

/** Finds the main window's page target (the dev origin, not the hold page). */
async function mainPageTarget() {
  const targets = await pageTargets();
  const page = targets.find(
    (target) => target.type === "page" && !target.url.includes(`:${HOLD_PORT}`),
  );
  if (!page) throw new Error("no main-window page target on the CDP endpoint");
  return page;
}

/** Finds the login window's page target, if open — the page target
 * that is not the main window (its URL may be the hold page or
 * about:blank while a navigation commits). */
async function loginPageTarget() {
  const targets = await pageTargets();
  const main = await mainPageTarget();
  return targets.find((target) => target.type === "page" && target.id !== main.id) ?? null;
}

const ws = new WebSocket((await mainPageTarget()).webSocketDebuggerUrl);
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

/** Sets a React-controlled <textarea> through the native value setter. */
async function setTextarea(selector, value) {
  const result = await evalExpr(
    "(() => { const area = document.querySelector(" +
      JSON.stringify(selector) +
      "); if (!area) return 'missing textarea';" +
      " const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;" +
      " setter.call(area, " +
      JSON.stringify(value) +
      "); area.dispatchEvent(new Event('input', { bubbles: true })); return 'ok'; })()",
  );
  if (result !== "ok") throw new Error(`setTextarea failed on ${selector}: ${result}`);
}

/** Closes the login window's CDP target (the user abandoning, J4-E). */
async function closeLoginWindow() {
  const login = await loginPageTarget();
  if (!login) throw new Error("the login window's target is gone already");
  await send("Target.closeTarget", { targetId: login.id });
}

fs.mkdirSync(outputDir, { recursive: true });

// Navigate to the accounts page (the nav link's real href — hash routing).
await evalExpr(
  `(() => { const link = document.querySelector('a[href="#/accounts"]');` +
    " if (!link) return 'missing nav link'; link.click(); return 'ok'; })()",
);
await waitFor(
  "the seeded account cards",
  `document.querySelectorAll('[data-account-card]').length === 2`,
);

// J4 step 1 → 2: open the login window (the hold page); the
// placeholder card shows. The window is a separate WebView — the main
// page only sees the placeholder. Wait for the window's page to
// actually land on the hold page (a healthy navigation) before the
// captures.
await evalExpr(
  `(() => { const buttons = [...document.querySelectorAll('button')];` +
    " const add = buttons.find((button) => button.textContent.includes('添加账号'));" +
    " if (!add) return 'missing add button'; add.click(); return 'ok'; })()",
);
await waitFor(
  "the signing-in placeholder card",
  `document.querySelector('[data-account-placeholder]') !== null`,
);
const holdLoaded = async () => {
  const login = await loginPageTarget();
  return login !== null && login.url.includes(`:${HOLD_PORT}`);
};
const holdDeadline = Date.now() + 30000;
while (Date.now() < holdDeadline) {
  if (await holdLoaded()) break;
  await sleep(300);
}
if (!(await holdLoaded())) {
  throw new Error("the login window never loaded the hold page");
}
await screenshot("t32-login-inflight.png");

// J4-E: close the login window (the user abandoning) — the
// placeholder goes, the card list is untouched (no ghost account).
await closeLoginWindow();
await waitFor(
  "the placeholder gone after the abandon",
  `document.querySelector('[data-account-placeholder]') === null`,
);
await waitFor(
  "still exactly two cards (no ghost account)",
  `document.querySelectorAll('[data-account-card]').length === 2`,
);
await screenshot("t32-login-aborted.png");

// FR-AC-02: the paste dialog.
await evalExpr(
  `(() => { const buttons = [...document.querySelectorAll('button')];` +
    " const paste = buttons.find((button) => button.textContent.includes('粘贴 Cookie'));" +
    " if (!paste) return 'missing paste button'; paste.click(); return 'ok'; })()",
);
await waitFor("the paste dialog", `document.querySelector('[data-paste-input]') !== null`);
await screenshot("t32-paste-dialog.png");

// A2: the missing login markers — the refusal names the fields.
await setTextarea("[data-paste-input]", "ttwid=device-only; odin_tt=odin");
await evalExpr(
  `(() => { const dialog = document.querySelector('[role="dialog"]');` +
    " const submit = dialog.querySelector('[data-paste-submit]');" +
    " if (!submit) return 'missing submit'; submit.click(); return 'ok'; })()",
);
await waitFor(
  "the missing-fields refusal",
  `(() => { const error = document.querySelector('[data-paste-error]');` +
    " return error !== null && error.textContent.includes('sessionid'); })()",
);
await screenshot("t32-paste-error-missing.png");

// The invalid-session refusal: the mock probe answers login-required
// for this pasted session id.
await setTextarea(
  "[data-paste-input]",
  "Cookie: sessionid=shot-invalid; sessionid_ss=shot-invalid; ttwid=shot-ttwid",
);
await evalExpr(
  `(() => { const dialog = document.querySelector('[role="dialog"]');` +
    " const submit = dialog.querySelector('[data-paste-submit]');" +
    " if (!submit) return 'missing submit'; submit.click(); return 'ok'; })()",
);
await waitFor(
  "the invalid-session refusal",
  `(() => { const error = document.querySelector('[data-paste-error]');` +
    " return error !== null && error.textContent.includes('验证未通过'); })()",
);
await screenshot("t32-paste-error-invalid.png");

// A1: a valid paste lands a third card (through the real parse →
// probe → seal → store chain) and notes the ignored line.
await setTextarea(
  "[data-paste-input]",
  "Accept: text/html\nCookie: sessionid=shot-valid; sessionid_ss=shot-valid-ss; ttwid=shot-ttwid",
);
await evalExpr(
  `(() => { const dialog = document.querySelector('[role="dialog"]');` +
    " const submit = dialog.querySelector('[data-paste-submit]');" +
    " if (!submit) return 'missing submit'; submit.click(); return 'ok'; })()",
);
await waitFor(
  "the pasted account landed (a third card)",
  `document.querySelectorAll('[data-account-card]').length === 3`,
);
await waitFor("the ignored-lines note", `document.querySelector('[data-paste-notice]') !== null`);
await screenshot("t32-paste-landed.png");

console.log("[shot] T 3.2 accounts walk complete");
ws.close();

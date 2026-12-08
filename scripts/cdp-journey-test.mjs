/**
 * Drive the full J1 UI journey via CDP and capture screenshots.
 * Uses a fresh fixture URL to avoid dedup.
 */
const WS_URL = "ws://127.0.0.1:9559/devtools/page/3563820703E3EC6BDE3FEFE2935D8D83";
const fs = await import("node:fs");
const evidenceDir = "D:\\Onebox\\AI-Builder\\lumicatch-project\\phases\\evidence\\m1";

function cdpSend(ws, method, params = {}, id) {
  ws.send(JSON.stringify({ id, method, params }));
}

function takeScreenshot(ws, path, id) {
  cdpSend(ws, "Page.captureScreenshot", { format: "png" }, id);
}

function evalJS(ws, expr, id) {
  cdpSend(
    ws,
    "Runtime.evaluate",
    {
      expression: expr,
      awaitPromise: true,
      returnByValue: true,
    },
    id,
  );
}

async function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

async function main() {
  const ws = new WebSocket(WS_URL);
  let nextId = 1;
  const pending = new Map();
  const screenshotQueue = [];
  let screenshotIdx = 0;

  const screenshots = [
    `${evidenceDir}\\j1-02-preview-card.png`,
    `${evidenceDir}\\j1-03-in-progress.png`,
    `${evidenceDir}\\j1-04-completion.png`,
    `${evidenceDir}\\j1-05-dom-final.png`,
  ];

  ws.addEventListener("message", (event) => {
    const data = JSON.parse(event.data);
    if (data.id && pending.has(data.id)) {
      const { resolve } = pending.get(data.id);
      pending.delete(data.id);
      resolve(data);
    }
  });

  function send(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  }

  function evalExpr(expr) {
    return send("Runtime.evaluate", {
      expression: expr,
      awaitPromise: true,
      returnByValue: true,
    });
  }

  function screenshot(path) {
    return send("Page.captureScreenshot", { format: "png" }).then((data) => {
      if (data.result?.data) {
        fs.writeFileSync(path, Buffer.from(data.result.data, "base64"));
        console.log(`Screenshot saved: ${path}`);
      }
    });
  }

  await new Promise((r) => ws.addEventListener("open", r));

  // Enable Runtime and Page
  await send("Runtime.enable");
  await send("Page.enable");

  // Step 1: Type a fresh fixture URL into the smart paste bar
  console.log("=== Step 1: Type fixture URL into smart paste bar ===");
  const typeResult = await evalExpr(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    if (!input) return JSON.stringify({ error: "input not found" });
    // Use the native setter to work with React's controlled input
    const nativeInputValueSetter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    nativeInputValueSetter.call(input, 'https://fixture.local/video/uitest');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    return JSON.stringify({ ok: true, value: input.value });
  })()`);
  console.log(
    "Type result:",
    typeResult.result?.result?.value || JSON.stringify(typeResult.result),
  );

  // Wait for the preview to render
  console.log("Waiting 3s for preview card...");
  await sleep(3000);

  // Check DOM for preview card
  const previewDom = await evalExpr(`JSON.stringify({
    bodyText: document.body?.innerText?.substring(0, 800),
    cards: Array.from(document.querySelectorAll('[class*="card"], [class*="preview"], [data-journey]')).map(el => ({
      tag: el.tagName, className: el.className?.substring(0, 80), text: el.innerText?.substring(0, 200),
      attrs: Array.from(el.attributes).map(a => a.name + '=' + a.value).join(', ')
    })),
    input: document.querySelector('[data-journey-input="true"]')?.value,
    toasts: Array.from(document.querySelectorAll('[class*="toast"], [role="alert"], [class*="Toast"]')).map(el => el.innerText),
    progressBars: Array.from(document.querySelectorAll('[class*="progress"], [role="progressbar"]')).map(el => el.innerText)
  })`);
  console.log("Preview DOM:", previewDom.result?.result?.value);

  // Take screenshot of preview state
  await screenshot(screenshots[0]);

  // Step 2: Press Enter to trigger download
  console.log("\n=== Step 2: Press Enter to start download ===");
  await evalExpr(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    if (!input) return JSON.stringify({ error: "input not found" });
    input.focus();
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true }));
    return JSON.stringify({ ok: true });
  })()`);

  // Wait 2s for in-progress state
  console.log("Waiting 2s for in-progress state...");
  await sleep(2000);

  // Check DOM for in-progress
  const progressDom = await evalExpr(`JSON.stringify({
    bodyText: document.body?.innerText?.substring(0, 800),
    progressBars: Array.from(document.querySelectorAll('[class*="progress"], [role="progressbar"]')).map(el => el.innerText),
    toasts: Array.from(document.querySelectorAll('[class*="toast"], [role="alert"]')).map(el => el.innerText),
    runItems: Array.from(document.querySelectorAll('[class*="run"], [class*="task"], [data-run-id]')).map(el => el.innerText?.substring(0, 200))
  })`);
  console.log("Progress DOM:", progressDom.result?.result?.value);

  // Take screenshot of in-progress state
  await screenshot(screenshots[1]);

  // Wait 15s for completion
  console.log("Waiting 15s for completion...");
  await sleep(15000);

  // Check DOM for completion
  const completionDom = await evalExpr(`JSON.stringify({
    bodyText: document.body?.innerText?.substring(0, 1000),
    toasts: Array.from(document.querySelectorAll('[class*="toast"], [role="alert"], [class*="Toast"]')).map(el => el.innerText),
    progressBars: Array.from(document.querySelectorAll('[class*="progress"], [role="progressbar"]')).map(el => el.innerText),
    cards: Array.from(document.querySelectorAll('[class*="card"]')).map(el => el.innerText?.substring(0, 200))
  })`);
  console.log("Completion DOM:", completionDom.result?.result?.value);

  // Take screenshot of completion state
  await screenshot(screenshots[2]);

  // Also save DOM state
  fs.writeFileSync(
    screenshots[3].replace(".png", ".json"),
    completionDom.result?.result?.value || "{}",
  );
  console.log("DOM state saved");

  // Check process responding via IPC
  const finalStatus = await evalExpr(`(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const runs = await invoke('list_work_runs', {});
      return JSON.stringify({ ok: true, runs });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message } });
    }
  })()`);
  console.log("\n=== Final IPC status ===");
  console.log(finalStatus.result?.result?.value);

  ws.close();
  console.log("\n=== J1 UI journey test complete ===");
}

main().catch((e) => console.error("Fatal:", e));

/**
 * Test E1: unsupported link inline error via UI.
 * Types an unsupported URL, presses Enter, waits, then captures DOM + screenshot.
 */
const WS_URL = "ws://127.0.0.1:9559/devtools/page/3563820703E3EC6BDE3FEFE2935D8D83";
const fs = await import("node:fs");

function send(ws, method, params, id) {
  ws.send(JSON.stringify({ id, method, params }));
}

const ws = new WebSocket(WS_URL);
let nextId = 1;
const pending = new Map();

ws.addEventListener("message", (event) => {
  const data = JSON.parse(event.data);
  if (data.id && pending.has(data.id)) {
    const { resolve } = pending.get(data.id);
    pending.delete(data.id);
    resolve(data);
  }
});

function call(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    send(ws, method, params, id);
  });
}

function evaluate(expression) {
  return call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
}

function screenshot(path) {
  return call("Page.captureScreenshot", { format: "png" }).then((data) => {
    if (data.result?.data) {
      fs.writeFileSync(path, Buffer.from(data.result.data, "base64"));
      console.log(`Screenshot saved: ${path}`);
    }
  });
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

async function main() {
  await new Promise((r) => ws.addEventListener("open", r));
  await call("Runtime.enable");
  await call("Page.enable");

  // Type an unsupported URL
  console.log("=== Typing unsupported URL ===");
  const typeResult = await evaluate(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    if (!input) return JSON.stringify({error: 'input not found'});
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(input, 'https://random-site.example.com/post/123');
    input.dispatchEvent(new Event('input', {bubbles: true}));
    return JSON.stringify({ok: true, value: input.value});
  })()`);
  console.log("Type result:", typeResult.result?.result?.value);

  // Press Enter to trigger preview
  console.log("=== Pressing Enter ===");
  const enterResult = await evaluate(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    if (!input) return JSON.stringify({error: 'input not found'});
    input.focus();
    input.dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true}));
    return JSON.stringify({ok: true});
  })()`);
  console.log("Enter result:", enterResult.result?.result?.value);

  // Wait for inline error
  console.log("Waiting 2s for inline error...");
  await sleep(2000);

  // Check DOM
  const domResult = await evaluate(`JSON.stringify({
    bodyText: document.body?.innerText?.substring(0, 600),
    input: document.querySelector('[data-journey-input="true"]')?.value,
    inlineErrors: Array.from(document.querySelectorAll('[class*="destructive"], [class*="error"], [class*="red"], [role="alert"], [aria-invalid="true"]')).map(el => ({
      tag: el.tagName, className: el.className?.substring(0, 100), text: el.innerText?.substring(0, 200)
    })),
    previewCards: Array.from(document.querySelectorAll('[class*="card"]')).filter(el => el.innerText?.includes('fixture') || el.innerText?.includes('random')).map(el => el.innerText?.substring(0, 200))
  })`);
  console.log("DOM state:", domResult.result?.result?.value);

  // Take screenshot
  const evidenceDir = "D:\\Onebox\\AI-Builder\\lumicatch-project\\phases\\evidence\\m1";
  await screenshot(`${evidenceDir}\\j1-e1-unsupported-link.png`);

  ws.close();
  console.log("=== E1 test complete ===");
}

main().catch((e) => console.error("Fatal:", e));

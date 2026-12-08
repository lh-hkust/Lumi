/**
 * CDP test client for J1 pipeline verification.
 * Connects to WebView2 DevTools Protocol and executes JS in the Tauri WebView.
 * Usage: node scripts/cdp-test.mjs <command>
 * Commands: check-tauri, preview, start, status, list, e1-paid, e1-unsupported
 */
const WS_URL = "ws://127.0.0.1:9559/devtools/page/3563820703E3EC6BDE3BEFE2935D8D83";

const cmd = process.argv[2] || "check-tauri";

const expressions = {
  "check-tauri": `JSON.stringify({
    hasTauri: typeof __TAURI_INTERNALS__,
    hasInvoke: typeof window.__TAURI_INTERNALS__?.invoke,
    hasCore: typeof window.__TAURI_INTERNALS__?.core,
    keys: typeof __TAURI_INTERNALS__ === 'object' ? Object.keys(__TAURI_INTERNALS__) : null,
    location: window.location.href,
    title: document.title
  })`,

  preview: `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('preview_work', { url: 'https://fixture.local/video/demo' });
      return JSON.stringify({ ok: true, data: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "preview-gallery": `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('preview_work', { url: 'https://fixture.local/gallery/demo' });
      return JSON.stringify({ ok: true, data: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  start: `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('start_single_work', { url: 'https://fixture.local/video/demo' });
      return JSON.stringify({ ok: true, runId: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "start-gallery": `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('start_single_work', { url: 'https://fixture.local/gallery/demo' });
      return JSON.stringify({ ok: true, runId: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  status: `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const runs = await invoke('list_work_runs', {});
      return JSON.stringify({ ok: true, runs });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "e1-paid": `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('preview_work', { url: 'https://fixture.local/paid/demo' });
      return JSON.stringify({ ok: true, data: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "preview-fresh": `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('preview_work', { url: 'https://fixture.local/video/freshtest' });
      return JSON.stringify({ ok: true, data: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "start-fresh": `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('start_single_work', { url: 'https://fixture.local/video/freshtest' });
      return JSON.stringify({ ok: true, runId: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "type-url": `(() => {
    try {
      const input = document.querySelector('[data-journey-input="true"]');
      if (!input) return JSON.stringify({ error: "input not found" });
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setter.call(input, 'https://fixture.local/video/uitest');
      input.dispatchEvent(new Event('input', { bubbles: true }));
      return JSON.stringify({ ok: true, value: input.value });
    } catch(e) { return JSON.stringify({ error: String(e) }); }
  })()`,

  "type-unsupported": `(() => {
    try {
      const input = document.querySelector('[data-journey-input="true"]');
      if (!input) return JSON.stringify({ error: "input not found" });
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setter.call(input, 'https://random-site.example.com/post/123');
      input.dispatchEvent(new Event('input', { bubbles: true }));
      return JSON.stringify({ ok: true, value: input.value });
    } catch(e) { return JSON.stringify({ error: String(e) }); }
  })()`,

  "type-paid": `(() => {
    try {
      const input = document.querySelector('[data-journey-input="true"]');
      if (!input) return JSON.stringify({ error: "input not found" });
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setter.call(input, 'https://fixture.local/paid/demo');
      input.dispatchEvent(new Event('input', { bubbles: true }));
      return JSON.stringify({ ok: true, value: input.value });
    } catch(e) { return JSON.stringify({ error: String(e) }); }
  })()`,

  "press-enter": `(() => {
    try {
      const input = document.querySelector('[data-journey-input="true"]');
      if (!input) return JSON.stringify({ error: "input not found" });
      input.focus();
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true }));
      return JSON.stringify({ ok: true });
    } catch(e) { return JSON.stringify({ error: String(e) }); }
  })()`,

  "e1-unsupported": `(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('preview_work', { url: 'https://random-site.example.com/post/123' });
      return JSON.stringify({ ok: true, data: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message, str: String(e) } });
    }
  })()`,

  "dom-state": `JSON.stringify({
    bodyText: document.body?.innerText?.substring(0, 500),
    inputElements: Array.from(document.querySelectorAll('input, textarea')).map(el => ({
      type: el.type, placeholder: el.placeholder, value: el.value, id: el.id, className: el.className
    })),
    buttons: Array.from(document.querySelectorAll('button')).map(el => ({
      text: el.innerText?.trim(), disabled: el.disabled, className: el.className
    })),
    cards: Array.from(document.querySelectorAll('[class*="card"], [class*="preview"], [class*="toast"]')).map(el => ({
      tag: el.tagName, className: el.className, text: el.innerText?.substring(0, 200)
    }))
  })`,
};

async function run() {
  const expr = expressions[cmd];
  if (!expr) {
    console.error(`Unknown command: ${cmd}. Available: ${Object.keys(expressions).join(", ")}`);
    process.exit(1);
  }

  const ws = new WebSocket(WS_URL);
  let msgId = 1;

  const timeout = setTimeout(() => {
    console.error("Timeout waiting for CDP response");
    process.exit(1);
  }, 30000);

  ws.addEventListener("open", () => {
    // Enable Runtime first
    ws.send(JSON.stringify({ id: msgId++, method: "Runtime.enable" }));
  });

  let runtimeEnabled = false;
  let evalResult = null;

  ws.addEventListener("message", async (event) => {
    const data = JSON.parse(event.data);

    if (data.id === 1 && !runtimeEnabled) {
      runtimeEnabled = true;
      // Now send the evaluate command with awaitPromise
      ws.send(
        JSON.stringify({
          id: msgId++,
          method: "Runtime.evaluate",
          params: {
            expression: expr,
            awaitPromise: true,
            returnByValue: true,
          },
        }),
      );
    }

    if (data.id === 2) {
      evalResult = data;
      clearTimeout(timeout);
      if (data.result?.result?.value) {
        console.log(data.result.result.value);
      } else if (data.result?.result?.description) {
        console.log(data.result.result.description);
      } else if (data.result?.exceptionDetails) {
        console.log(JSON.stringify({ error: data.result.exceptionDetails }));
      } else {
        console.log(JSON.stringify(data.result));
      }
      ws.close();
      process.exit(0);
    }
  });

  ws.addEventListener("error", (err) => {
    console.error("WebSocket error:", err);
    clearTimeout(timeout);
    process.exit(1);
  });
}

run();

/**
 * Test fresh download with a new fixture URL to verify full registration.
 */
const WS_URL = "ws://127.0.0.1:9559/devtools/page/3563820703E3EC6BDE3FEFE2935D8D83";

async function cdpEval(expr) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(WS_URL);
    let msgId = 1;
    const timeout = setTimeout(() => {
      reject(new Error("CDP timeout"));
      ws.close();
    }, 30000);

    ws.addEventListener("open", () => {
      ws.send(JSON.stringify({ id: msgId++, method: "Runtime.enable" }));
    });

    let enabled = false;

    ws.addEventListener("message", (event) => {
      const data = JSON.parse(event.data);
      if (data.id === 1 && !enabled) {
        enabled = true;
        ws.send(
          JSON.stringify({
            id: msgId++,
            method: "Runtime.evaluate",
            params: { expression: expr, awaitPromise: true, returnByValue: true },
          }),
        );
      }
      if (data.id === 2) {
        clearTimeout(timeout);
        ws.close();
        if (data.result?.result?.value) {
          resolve(JSON.parse(data.result.result.value));
        } else if (data.result?.exceptionDetails) {
          resolve({ error: data.result.exceptionDetails });
        } else {
          resolve(data.result);
        }
      }
    });

    ws.addEventListener("error", (err) => {
      clearTimeout(timeout);
      reject(err);
    });
  });
}

async function main() {
  // Step 1: Preview a fresh URL
  console.log("=== Step 1: Preview fresh URL ===");
  const preview = await cdpEval(`(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('preview_work', { url: 'https://fixture.local/video/freshtest' });
      return JSON.stringify({ ok: true, data: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message } });
    }
  })()`);
  console.log(JSON.stringify(preview, null, 2));

  // Step 2: Start the download
  console.log("\n=== Step 2: Start fresh download ===");
  const start = await cdpEval(`(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const result = await invoke('start_single_work', { url: 'https://fixture.local/video/freshtest' });
      return JSON.stringify({ ok: true, runId: result });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message } });
    }
  })()`);
  console.log(JSON.stringify(start, null, 2));

  // Step 3: Wait a bit for the trickle download, then poll status
  console.log("\n=== Step 3: Waiting 5s for download... ===");
  await new Promise((r) => setTimeout(r, 5000));

  const status1 = await cdpEval(`(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const runs = await invoke('list_work_runs', {});
      return JSON.stringify({ ok: true, runs });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message } });
    }
  })()`);
  console.log("Status after 5s:", JSON.stringify(status1, null, 2));

  // Step 4: Wait more and check again
  console.log("\n=== Step 4: Waiting 10s more... ===");
  await new Promise((r) => setTimeout(r, 10000));

  const status2 = await cdpEval(`(async () => {
    try {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const runs = await invoke('list_work_runs', {});
      return JSON.stringify({ ok: true, runs });
    } catch (e) {
      return JSON.stringify({ ok: false, error: { code: e?.code, message: e?.message } });
    }
  })()`);
  console.log("Status after 15s:", JSON.stringify(status2, null, 2));

  console.log("\n=== Done ===");
}

main().catch((e) => console.error("Fatal:", e));

/**
 * Capture a screenshot via CDP Page.captureScreenshot.
 * Usage: node scripts/cdp-screenshot.mjs <output-path>
 */
const WS_URL = "ws://127.0.0.1:9559/devtools/page/3563820703E3EC6BDE3BEFE2935D8D83";
const outputPath = process.argv[2] || "./screenshot.png";
const fs = await import("node:fs");

const ws = new WebSocket(WS_URL);
let msgId = 1;
const timeout = setTimeout(() => {
  console.error("Timeout");
  process.exit(1);
}, 15000);

ws.addEventListener("open", () => {
  ws.send(JSON.stringify({ id: msgId++, method: "Page.enable" }));
});

let pageEnabled = false;

ws.addEventListener("message", (event) => {
  const data = JSON.parse(event.data);
  if (data.id === 1 && !pageEnabled) {
    pageEnabled = true;
    ws.send(
      JSON.stringify({
        id: msgId++,
        method: "Page.captureScreenshot",
        params: { format: "png" },
      }),
    );
  }
  if (data.id === 2) {
    clearTimeout(timeout);
    if (data.result?.data) {
      const buf = Buffer.from(data.result.data, "base64");
      fs.writeFileSync(outputPath, buf);
      console.log(`Screenshot saved: ${outputPath} (${buf.length} bytes)`);
    } else {
      console.error("No screenshot data:", JSON.stringify(data));
    }
    ws.close();
    process.exit(0);
  }
});

ws.addEventListener("error", (err) => {
  console.error("WS error:", err);
  clearTimeout(timeout);
  process.exit(1);
});

#!/usr/bin/env node
// res03-flw02-bench.mjs — TODO-D-04 (RES-03/FLW-02 release-bench lane)
//
// Measurement script for the release-bench lane: drives the same J1
// fixture sequence as res03-flw02-fixture.mjs (paste -> preview -> collect
// x 3 links -> 12s sampling window of RSS + fps), parameterized to the
// bench binary's CDP endpoint.
//
// Usage:
//   node scripts/perf/res03-flw02-bench.mjs [CDP_URL] [OUTPUT_FILE]
//
// Defaults:
//   CDP_URL    = http://localhost:9561/json
//   OUTPUT_FILE = res03-flw02-bench-release.jsonl
//
// Prerequisites:
//   1. Run scripts/perf/bench-release-lane.sh --build-only
//   2. Run scripts/perf/bench-release-lane.sh --run-only
//   3. Then run this script.

const { execFileSync } = await import("node:child_process");
const fs = await import("node:fs");

const CDP = process.argv[2] || "http://localhost:9561/json";
const OUT = process.argv[3] || "res03-flw02-bench-release.jsonl";

console.log(`[res03-flw02-bench] CDP: ${CDP}`);
console.log(`[res03-flw02-bench] output: ${OUT}`);

fs.writeFileSync(OUT, "");

const targets = await (await fetch(CDP)).json();
const page = targets.find((t) => t.type === "page");
if (!page) {
  console.error("No page target found at CDP endpoint. Is the bench binary running?");
  process.exit(1);
}
const ws = new WebSocket(page.webSocketDebuggerUrl);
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
const call = (method, params = {}) =>
  new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, { resolve });
    ws.send(JSON.stringify({ id, method, params }));
  });
const ev = async (expr) =>
  (await call("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }))
    .result.result.value;
await new Promise((r) => ws.addEventListener("open", r));
await call("Runtime.enable");

const pid = Number(
  execFileSync("powershell", ["-NoProfile", "-Command",
    "(Get-Process lumicatch -ErrorAction SilentlyContinue | Select-Object -First 1).Id"],
    { encoding: "utf8" }).trim(),
);
if (!pid) {
  console.error("lumicatch process not found. Is the bench binary running?");
  process.exit(1);
}
console.log(`[res03-flw02-bench] pid: ${pid}`);

await ev("window.location.hash = '#/'");
await new Promise((r) => setTimeout(r, 900));

async function j1Collect(link) {
  await ev(`(() => {
    const input = document.querySelector('[data-journey-input]');
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, '${link}');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    return 'sent';
  })()`);
  const deadline = Date.now() + 8000;
  let ready = false;
  while (Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 150));
    ready = await ev(`(() => {
      const card = document.querySelector('.shadow-elevation-1');
      const collect = card && [...card.querySelectorAll('button')].find(b => (b.textContent || '').includes('\u6536\u85cf'));
      return collect ? 1 : 0;
    })()`);
    if (ready) break;
  }
  if (!ready) throw new Error("preview card did not render for " + link);
  await ev(`(() => {
    const card = document.querySelector('.shadow-elevation-1');
    const collect = [...card.querySelectorAll('button')].find(b => (b.textContent || '').includes('\u6536\u85cf'));
    collect.click();
    return 'collected';
  })()`);
  return true;
}

const LINKS = [
  "https://fixture.local/video/perf-a",
  "https://fixture.local/video/perf-b",
  "https://fixture.local/video/perf-c",
];
for (const link of LINKS) {
  await j1Collect(link);
  await new Promise((r) => setTimeout(r, 300));
}
console.log("[res03-flw02-bench] three collects fired; sampling starts");

const samples = [];
const t0 = Date.now();
while (Date.now() - t0 < 12000) {
  const at = new Date().toISOString();
  let wsBytes = null;
  try {
    const out = execFileSync("powershell", ["-NoProfile", "-Command",
      `(Get-Process -Id ${pid} -ErrorAction SilentlyContinue).WorkingSet64`],
      { encoding: "utf8", timeout: 8000 }).trim();
    wsBytes = out ? Number(out) : null;
  } catch {}
  const fps = await ev(`(async () => {
    let frames = 0; const start = performance.now();
    const loop = () => { frames++; if (performance.now() - start < 1200) requestAnimationFrame(loop); };
    requestAnimationFrame(loop);
    await new Promise((r) => setTimeout(r, 1300));
    return Math.round((frames / (performance.now() - start)) * 1000);
  })()`);
  const row = { t: at, ms: Date.now() - t0, wsBytes, fps };
  samples.push(row);
  fs.appendFileSync(OUT, JSON.stringify(row) + "\n");
  console.log(JSON.stringify(row));
}

const wsValues = samples.filter((s) => s.wsBytes).map((s) => s.wsBytes);
const fpsValues = samples.map((s) => s.fps).filter((v) => v > 0);
const summary = {
  pid,
  caliber: "release-bench",
  peakWs: Math.max(...wsValues),
  peakWsMB: +(Math.max(...wsValues) / 1048576).toFixed(1),
  fpsMin: Math.min(...fpsValues),
  fpsMedian: fpsValues.slice().sort((a, b) => a - b)[Math.floor(fpsValues.length / 2)],
  note: "release-bench caliber: release profile + bench-fixture feature + loopback trickle. NOT shipping release caliber.",
};
fs.appendFileSync(OUT, JSON.stringify({ summary }) + "\n");
console.log("[res03-flw02-bench] summary:");
console.log(JSON.stringify({ summary }, null, 2));
ws.close();

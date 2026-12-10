/**
 * cdp-u13-h1 — T U.13's U13-H1 L4 live drive (UX-R1-10/11/15).
 *
 * Three scenarios against a `pnpm tauri dev` lane seeded with
 * LUMICATCH_DEV_FIXTURES=1 + LUMICATCH_DEV_SCHEDULE_SEED (the
 * merged-1h zombie run — the 0-progress row) + LUMICATCH_DEV_LIBRARY_SEED
 * (the author facets) — LUMICATCH_DATA_DIR redirected to a sandbox:
 *
 *   ① the 0-progress row's neutral waiting note (the zombie running
 *      run crosses the 3-minute threshold; the script polls for it),
 *   ② the author combobox: type-to-filter + Enter commit,
 *   ③ the J2 mode tabs' keyboard contract: roving tabindex + the arrow
 *      walk skipping the refused (greyed) tab + Home.
 *
 * Usage: node scripts/cdp-u13-h1.mjs (the WebView2 CDP endpoint on 9559).
 */
import { mkdirSync, writeFileSync } from "node:fs";

const CDP_HTTP = "http://localhost:9559/json";
const EVIDENCE_DIR = "D:\\Onebox\\AI-Builder\\lumicatch-project\\phases\\evidence\\ux-r3";
const RECORD_PATH = `${EVIDENCE_DIR}\\u13-h1-keyboard-record.json`;

/** The fixture author with all three mode tabs enabled (the walk's
 * room: posts → likes → collections, wrap, Home). The `private` author
 * refuses BOTH likes and collections (fixture.rs's E2 face), leaving a
 * single enabled tab — no room to rove, so the walk uses this one. */
const WALK_AUTHOR_URL = "https://fixture.local/author/demo";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findMainTarget() {
  const targets = await (await fetch(CDP_HTTP)).json();
  const page = targets.find((t) => t.type === "page" && /localhost:1420/.test(t.url ?? ""));
  if (!page) throw new Error(`no main-window target among ${targets.map((t) => t.url)}`);
  return page.webSocketDebuggerUrl;
}

async function main() {
  mkdirSync(EVIDENCE_DIR, { recursive: true });
  const ws = new WebSocket(await findMainTarget());
  let nextId = 1;
  const pending = new Map();

  ws.addEventListener("message", (event) => {
    const data = JSON.parse(event.data);
    if (data.id && pending.has(data.id)) {
      pending.get(data.id).resolve(data);
      pending.delete(data.id);
    }
  });

  const send = (method, params = {}) =>
    new Promise((resolve) => {
      const id = nextId++;
      pending.set(id, { resolve });
      ws.send(JSON.stringify({ id, method, params }));
    });

  const evalExpr = async (expression) => {
    const reply = await send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    const value = reply.result?.result?.value;
    if (value === undefined) throw new Error(`eval failed: ${JSON.stringify(reply.result)}`);
    return value;
  };

  const screenshot = async (name) => {
    const reply = await send("Page.captureScreenshot", { format: "png" });
    const path = `${EVIDENCE_DIR}\\${name}`;
    writeFileSync(path, Buffer.from(reply.result.data, "base64"));
    console.log(`shot: ${name}`);
    return path;
  };

  const record = { scenario2: {}, scenario3: {} };
  await new Promise((resolve) => ws.addEventListener("open", resolve));
  await send("Runtime.enable");
  await send("Page.enable");

  // — ② the author combobox (runs first: the 0-progress note needs the
  //     zombie run to be past the 3-minute threshold, which the app's
  //     own clock reaches while these scenarios walk) —
  console.log("=== (2) author combobox: filter + keyboard commit ===");
  evalExpr(`window.location.hash = "#/"; "ok"`);
  await sleep(1200);
  const facets = await evalExpr(`(() => {
    const input = document.querySelector('[data-browse-filter="author"]');
    if (!input) return { error: "author filter input not found" };
    input.focus();
    const native = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
    native.call(input, "北");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    return { ok: true, role: input.getAttribute("role") };
  })()`);
  console.log("combobox open+query:", JSON.stringify(facets));
  await sleep(400);
  const openState = await evalExpr(`(() => {
    const listbox = document.querySelector('[data-combobox-listbox="true"]');
    const input = document.querySelector('[data-browse-filter="author"]');
    return {
      expanded: input?.getAttribute("aria-expanded"),
      autocomplete: input?.getAttribute("aria-autocomplete"),
      activedescendant: input?.getAttribute("aria-activedescendant"),
      options: Array.from(document.querySelectorAll('[data-combobox-option]')).map((el) => el.textContent),
      emptyRow: document.querySelector('[data-combobox-empty]')?.textContent ?? null,
      selected: document.querySelector('[role="option"][aria-selected="true"]')?.textContent ?? null,
    };
  })()`);
  console.log("combobox open state:", JSON.stringify(openState));
  record.scenario2.open = openState;
  await screenshot("u13-h1-author-combobox-open.png");

  // Enter commits the active option (the first match — 北岛).
  const enterCommit = await evalExpr(`(() => {
    const input = document.querySelector('[data-browse-filter="author"]');
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    return { committed: true };
  })()`);
  await sleep(900);
  const committedState = await evalExpr(`(() => {
    const input = document.querySelector('[data-browse-filter="author"]');
    return {
      expanded: input?.getAttribute("aria-expanded"),
      displayed: input?.value,
      listboxOpen: document.querySelector('[data-combobox-listbox]') !== null,
      gridCount: document.body.innerText.match(/共 (\\d+) 个作品/)?.[1] ?? null,
    };
  })()`);
  console.log("combobox after Enter:", JSON.stringify({ ...enterCommit, ...committedState }));
  record.scenario2.commit = committedState;
  await screenshot("u13-h1-author-combobox-committed.png");

  // — ③ the J2 mode tabs: the roving walk skipping the refused tab —
  console.log("=== (3) J2 mode tabs: arrow walk + Home ===");
  const typed = await evalExpr(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    if (!input) return { error: "smart bar not found" };
    const native = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
    native.call(input, ${JSON.stringify(WALK_AUTHOR_URL)});
    input.dispatchEvent(new Event("input", { bubbles: true }));
    return { ok: true };
  })()`);
  console.log("smart bar typed:", JSON.stringify(typed));
  await evalExpr(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    return "entered";
  })()`);
  await sleep(2500);
  const cardBefore = await evalExpr(`(() => {
    const card = document.querySelector('[data-batch-card="true"]');
    if (!card) return { error: "author card not found" };
    return {
      tabs: Array.from(document.querySelectorAll('[data-batch-tab]')).map((el) => ({
        kind: el.getAttribute("data-batch-tab"),
        selected: el.getAttribute("aria-selected"),
        tabindex: el.getAttribute("tabindex"),
        disabled: el.disabled,
        text: el.textContent,
      })),
    };
  })()`);
  console.log("tabs before:", JSON.stringify(cardBefore));
  record.scenario3.before = cardBefore;

  // Focus the selected tab (the roving tabindex's tab stop), then walk.
  const focusSelected = await evalExpr(`(() => {
    const tab = document.querySelector('[data-batch-tab][tabindex="0"]');
    if (!tab) return { error: "no tab stop" };
    tab.focus();
    return { focused: document.activeElement?.getAttribute("data-batch-tab") };
  })()`);
  console.log("focused tab:", JSON.stringify(focusSelected));

  const keyStep = async (key) => {
    const before = await evalExpr(`document.activeElement?.getAttribute("data-batch-tab")`);
    await evalExpr(`(() => {
      const el = document.activeElement;
      el.dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(key)}, bubbles: true }));
      return "dispatched";
    })()`);
    await sleep(250);
    const after = await evalExpr(`(() => {
      const tabs = Array.from(document.querySelectorAll('[data-batch-tab]')).map((el) => ({
        kind: el.getAttribute("data-batch-tab"),
        selected: el.getAttribute("aria-selected"),
        tabindex: el.getAttribute("tabindex"),
      }));
      return { focusedKind: document.activeElement?.getAttribute("data-batch-tab"), tabs };
    })()`);
    console.log(
      `key ${key}: ${before} -> ${after.focusedKind} selected=${after.tabs.find((t) => t.selected === "true")?.kind}`,
    );
    return { key, from: before, ...after };
  };

  record.scenario3.steps = [];
  record.scenario3.steps.push(await keyStep("ArrowRight")); // posts -> likes
  await screenshot("u13-h1-batch-tabs-keyboard.png");
  record.scenario3.steps.push(await keyStep("ArrowRight")); // likes -> collections
  record.scenario3.steps.push(await keyStep("ArrowRight")); // collections -> posts (wrap)
  record.scenario3.steps.push(await keyStep("ArrowLeft")); // posts -> collections (wrap back)
  record.scenario3.steps.push(await keyStep("Home")); // -> the first tab (posts)
  await evalExpr(`window.location.hash = "#/tasks"; "nav"`);
  await sleep(800);

  // — ① the 0-progress row's neutral note (poll: the zombie run crosses
  //     the 3-minute threshold while the scenarios above walked) —
  console.log("=== (1) 0-progress row: polling for the neutral note ===");
  let zeroRow = null;
  for (let attempt = 0; attempt < 30; attempt += 1) {
    zeroRow = await evalExpr(`(() => {
      const note = document.querySelector('[data-task-zero-progress]');
      if (!note) return null;
      const row = note.closest('[data-task-run]');
      return {
        key: note.getAttribute("data-task-zero-progress"),
        note: note.textContent,
        rowTitle: row?.querySelector("p")?.textContent,
        rowCounts: row?.querySelector('[data-task-counts]')?.textContent,
        rowState: row?.querySelector("[data-task-state]")?.textContent,
      };
    })()`);
    if (zeroRow) break;
    if (attempt % 6 === 5)
      console.log(`  ...waiting for the 3-minute threshold (attempt ${attempt + 1}/30)`);
    await sleep(10_000);
  }
  if (!zeroRow) throw new Error("the 0-progress note never appeared (threshold timeout)");
  console.log("0-progress row:", JSON.stringify(zeroRow));
  record.scenario1 = zeroRow;
  await screenshot("u13-h1-tasks-zero-progress.png");

  writeFileSync(RECORD_PATH, JSON.stringify(record, null, 2));
  console.log(`record: ${RECORD_PATH}`);
  ws.close();
}

main().catch((error) => {
  console.error("Fatal:", error);
  process.exit(1);
});

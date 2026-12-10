/**
 * cdp-u14-h1 — T U.14's U14-H1 L4 live drive (UX-R1-08, IA §3: the smart
 * bar's focused-empty history dropdown).
 *
 * Scenarios against a `pnpm tauri dev` lane seeded with
 * LUMICATCH_DEV_FIXTURES=1 (the fixture platform) and LUMICATCH_DATA_DIR
 * redirected to a FRESH sandbox (a fresh sandbox starts with zero history —
 * scenario ⓪'s own precondition):
 *
 *   ⓪ zero history: a focused empty bar never expands (assertion-only —
 *      the fresh-install shot is already archived as
 *      u14-h1-fresh-no-history.png by the earlier run),
 *   ① the seed + the hostile faces: three recognized fixture URLs record
 *      (video → J1 card, gallery → J1 card, author → J2 author card); the
 *      E1 refusal and the E2 paid refusal never record (their shots are
 *      already archived — u14-h1-e1-refused.png; here they feed the
 *      exactly-3-rows assertion),
 *   ② the normal face: a focused empty bar expands newest-first; Escape
 *      dismisses until the next focus; typing closes (the paste journey,
 *      never filtering),
 *   ③ the keyboard contract: arrows move the active entry
 *      (aria-activedescendant/aria-selected follow), Enter commits — the
 *      URL fills the bar through the text-set path and the focus stays in
 *      the bar; the follow-up Enter previews it,
 *   ④ a focused bar that already holds text never expands (the fresh
 *      focus arm of the open rule),
 *   ⑤ the re-recognition floats the re-pasted URL back to the head.
 *
 * The L4 focus fix (the earlier runs' blocker): `Runtime.evaluate`'s
 * `input.focus()` does NOT fire WebView2's native focus events, so React's
 * delegated onFocus never runs — the dropdown's focused arm never armed.
 * This drive focuses the bar through REAL input instead, by priority:
 *   ① `Input.dispatchMouseEvent` — a trusted click on the bar's input
 *      (native focus → React onFocus),
 *   ② `Input.dispatchKeyEvent` — real Tab presses until the input takes
 *      focus,
 *   ③ a synthetic bubbling `focusin` (React's delegated onFocus listens
 *      at the root, so the event reaches it without native focus).
 * Every focus is verified against the page's own machine mirror
 * (`data-menu-focused` on the bar's container) — the record notes which
 * route actually armed it.
 *
 * Usage: node scripts/cdp-u14-h1.mjs (the WebView2 CDP endpoint on 9559).
 */
import { mkdirSync, writeFileSync } from "node:fs";

const CDP_HTTP = "http://localhost:9559/json";
const EVIDENCE_DIR = "D:/Onebox/AI-Builder/lumicatch-project/phases/evidence/ux-r3";
const RECORD_PATH = `${EVIDENCE_DIR}/u14-h1-record.json`;

// The fixture lane's recognizable URLs (fixture.rs): two J1 works, one
// J2 author target, the E2 paid refusal, and an off-lane E1 link. The
// gallery fixture keys on the work id containing "gallery" — hence the
// `demo-gallery` id (a plain `gallery/demo` parses to the same video
// work as `video/demo`).
const VIDEO_URL = "https://fixture.local/video/demo";
const GALLERY_URL = "https://fixture.local/gallery/demo-gallery";
const AUTHOR_URL = "https://fixture.local/author/demo";
const PAID_URL = "https://fixture.local/paid/demo";
const E1_URL = "https://example.com/not-a-link";

// The fixture cards' settled signals (fixture.rs's titles — the J1 card
// renders the title; the author card is the batch card; the refusals are
// the bar's inline alert and the paid note).
const VIDEO_TITLE = "fixture 视频样例";
const GALLERY_TITLE = "fixture 图集样例";
const PAID_NOTE = "付费内容";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findMainTarget() {
  // The dev lane takes a while to expose CDP (vite → cargo build → the
  // WebView2 boot); poll the endpoint before failing.
  for (let attempt = 0; attempt < 60; attempt += 1) {
    try {
      const targets = await (await fetch(CDP_HTTP)).json();
      const page = targets.find((t) => t.type === "page" && /localhost:1420/.test(t.url ?? ""));
      if (page) return page.webSocketDebuggerUrl;
    } catch {
      // not up yet
    }
    await sleep(2000);
  }
  throw new Error(`the CDP endpoint never exposed a localhost:1420 page target (${CDP_HTTP})`);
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
    const path = `${EVIDENCE_DIR}/${name}`;
    writeFileSync(path, Buffer.from(reply.result.data, "base64"));
    console.log(`shot: ${name}`);
    return path;
  };

  /** Polls a probe expression until it answers truthy (the settled signals). */
  const waitFor = async (probe, label, attempts = 40) => {
    for (let attempt = 0; attempt < attempts; attempt += 1) {
      const value = await evalExpr(probe);
      if (value) return value;
      await sleep(250);
    }
    throw new Error(`timeout waiting for: ${label}`);
  };

  // — smart-bar drive primitives —
  const setBar = (text) =>
    evalExpr(`(() => {
      const input = document.querySelector('[data-journey-input="true"]');
      if (!input) return { error: "smart bar not found" };
      input.focus();
      const native = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
      native.call(input, ${JSON.stringify(text)});
      input.dispatchEvent(new Event("input", { bubbles: true }));
      return { ok: true, value: input.value };
    })()`);
  const pressKey = (key) =>
    evalExpr(`(() => {
      const el = document.activeElement;
      el.dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(key)}, bubbles: true }));
      return { dispatched: ${JSON.stringify(key)} };
    })()`);

  /** The page's own machine mirror — the container's data hooks + the input's DOM facts. */
  const containerState = () =>
    evalExpr(`(() => {
      const container = document.querySelector("[data-history-count]");
      const input = document.querySelector('[data-journey-input="true"]');
      return {
        historyCount: container?.getAttribute("data-history-count") ?? null,
        menuOpen: container?.getAttribute("data-menu-open") ?? null,
        menuFocused: container?.getAttribute("data-menu-focused") ?? null,
        inputFocused: document.activeElement === input,
        value: input?.value ?? null,
      };
    })()`);

  /** The full bar face — the input's aria wiring + the rendered listbox rows. */
  const barState = () =>
    evalExpr(`(() => {
      const input = document.querySelector('[data-journey-input="true"]');
      return {
        value: input?.value ?? null,
        focused: document.activeElement === input,
        role: input?.getAttribute("role"),
        hasPopup: input?.getAttribute("aria-haspopup"),
        expanded: input?.getAttribute("aria-expanded"),
        controls: input?.getAttribute("aria-controls"),
        activedescendant: input?.getAttribute("aria-activedescendant"),
        listboxOpen: document.querySelector('[data-smart-bar-history]') !== null,
        rows: Array.from(document.querySelectorAll('[data-smart-bar-history-url]')).map((el) => ({
          url: el.getAttribute("data-smart-bar-history-url"),
          selected: el.getAttribute("aria-selected"),
          active: el.classList.contains("bg-accent"),
        })),
      };
    })()`);

  /** A trusted click (CDP Input domain) at the viewport point. */
  const realClickAt = async (x, y) => {
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x,
      y,
      button: "left",
      clickCount: 1,
    });
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x,
      y,
      button: "left",
      clickCount: 1,
    });
  };

  /** A trusted click (CDP Input domain) at the first match's rect center. */
  const realClickSelector = async (selector) => {
    const point = await evalExpr(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
    })()`);
    if (!point) throw new Error(`no element to click: ${selector}`);
    await realClickAt(point.x, point.y);
    return point;
  };

  /**
   * The L4 focus fix: arms the bar's React onFocus through real input, by
   * priority ① trusted CDP click → ② real Tab keys → ③ synthetic bubbling
   * focusin. Each route is verified against the page's machine mirror
   * (`data-menu-focused`) — the record notes which one actually armed it.
   */
  const focusBar = async () => {
    const routes = [];
    // ① a trusted click on the bar's input (native focus → React onFocus).
    await realClickSelector('[data-journey-input="true"]');
    await sleep(350);
    let state = await containerState();
    if (state.menuFocused === "true") return { route: "input.dispatchMouseEvent.click", state };
    routes.push(`① click: ${JSON.stringify(state)}`);

    // ② real Tab presses — walk the tab order until the input takes focus.
    for (let tab = 0; tab < 5; tab += 1) {
      await send("Input.dispatchKeyEvent", {
        type: "keyDown",
        key: "Tab",
        code: "Tab",
        windowsVirtualKeyCode: 9,
        nativeVirtualKeyCode: 9,
      });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
      await sleep(250);
      state = await containerState();
      if (state.menuFocused === "true") return { route: `input.dispatchKeyEvent.tab#${tab + 1}`, state };
      routes.push(`② tab#${tab + 1}: ${JSON.stringify(state)}`);
    }

    // ③ a synthetic bubbling focusin — React's delegated onFocus listens
    // at the root, so the event reaches the handler without native focus.
    await evalExpr(`(() => {
      document
        .querySelector('[data-journey-input="true"]')
        .dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
      return "focusin dispatched";
    })()`);
    await sleep(300);
    state = await containerState();
    if (state.menuFocused === "true") return { route: "focusin.synthetic", state };
    routes.push(`③ focusin: ${JSON.stringify(state)}`);

    throw new Error(`all three focus routes failed: ${routes.join(" | ")}`);
  };

  /**
   * Arms the bar's React onBlur through real input: a trusted click on the
   * journey container's own padding band (non-interactive chrome above the
   * bar — no control lives there), with a synthetic bubbling focusout as
   * the fallback.
   */
  const blurBar = async () => {
    const point = await evalExpr(`(() => {
      const input = document.querySelector('[data-journey-input="true"]');
      const r = input.getBoundingClientRect();
      // The p-6 padding band directly above the bar's row (inside the
      // journey container, outside any control).
      return { x: Math.max(r.x + 8, 8), y: Math.max(r.y - 12, 6) };
    })()`);
    await realClickAt(point.x, point.y);
    await sleep(300);
    let state = await containerState();
    if (state.menuFocused === "false") return { route: "input.dispatchMouseEvent.click", state };
    await evalExpr(`(() => {
      document
        .querySelector('[data-journey-input="true"]')
        .dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      return "focusout dispatched";
    })()`);
    await sleep(300);
    state = await containerState();
    if (state.menuFocused === "false") return { route: "focusout.synthetic", state };
    throw new Error(`the blur routes failed: ${JSON.stringify(state)}`);
  };

  const pasteAndEnter = async (url) => {
    const set = await setBar(url);
    if (set.error) throw new Error(set.error);
    await sleep(150);
    await pressKey("Enter");
  };

  const record = {};
  await new Promise((resolve) => ws.addEventListener("open", resolve));
  await send("Runtime.enable");
  await send("Page.enable");
  await evalExpr(`window.location.hash = "#/"; "ok"`);
  await sleep(1200);
  await waitFor(
    `document.querySelector('[data-journey-input="true"]') !== null`,
    "the smart bar input",
  );

  // — ⓪ zero history: a focused empty bar never expands —
  // (assertion-only: the fresh-install shot is already archived as
  // u14-h1-fresh-no-history.png by the earlier run)
  console.log("=== (0) zero history: focus never expands ===");
  const focus0 = await focusBar();
  record.focusRoute = focus0.route;
  record.scenario0 = await containerState();
  console.log(`focus route: ${focus0.route}`);
  console.log("fresh focus:", JSON.stringify(record.scenario0));
  if (
    record.scenario0.historyCount !== "0" ||
    record.scenario0.menuFocused !== "true" ||
    record.scenario0.menuOpen === "true"
  ) {
    throw new Error(`zero history must not expand: ${JSON.stringify(record.scenario0)}`);
  }
  record.scenario0Bar = await barState();
  if (record.scenario0Bar.listboxOpen || record.scenario0Bar.expanded === "true") {
    throw new Error("zero history must not render the listbox");
  }
  await blurBar();

  // — ① the seed (three recognized URLs) + the hostile faces —
  console.log("=== (1) seed + hostile: recognized URLs record, refusals do not ===");
  await pasteAndEnter(VIDEO_URL);
  await waitFor(`document.body.innerText.includes(${JSON.stringify(VIDEO_TITLE)})`, "the video card");
  console.log("video card up (J1 recognized)");
  await pasteAndEnter(GALLERY_URL);
  await waitFor(
    `document.body.innerText.includes(${JSON.stringify(GALLERY_TITLE)})`,
    "the gallery card",
  );
  console.log("gallery card up (J1 recognized)");
  await pasteAndEnter(AUTHOR_URL);
  await waitFor(`document.querySelector('[data-batch-card="true"]') !== null`, "the author card");
  console.log("author card up (J2 recognized)");
  await pasteAndEnter(E1_URL);
  await waitFor(`document.querySelector('p[role="alert"]') !== null`, "the E1 inline refusal");
  console.log("E1 refused (never records)");
  await pasteAndEnter(PAID_URL);
  await waitFor(
    `document.body.innerText.includes(${JSON.stringify(PAID_NOTE)})`,
    "the E2 paid card",
  );
  console.log("E2 blocked card up (paid — not re-pasteable, never records)");

  // — ② the normal face: a focused empty bar expands newest-first —
  console.log("=== (2) empty bar expands newest-first; Escape; refocus re-expands ===");
  await setBar("");
  await sleep(300);
  const focus2 = await focusBar();
  await sleep(300);
  record.scenario2Open = await barState();
  record.scenario2OpenContainer = await containerState();
  console.log("expanded:", JSON.stringify(record.scenario2OpenContainer));
  const rows2 = record.scenario2Open.rows.map((row) => row.url);
  if (
    record.scenario2OpenContainer.menuOpen !== "true" ||
    !record.scenario2Open.listboxOpen ||
    record.scenario2Open.rows.length !== 3 ||
    rows2[0] !== AUTHOR_URL ||
    rows2[1] !== GALLERY_URL ||
    rows2[2] !== VIDEO_URL
  ) {
    throw new Error(`unexpected history rows: ${JSON.stringify(record.scenario2Open.rows)}`);
  }
  await screenshot("u14-h1-empty-expanded.png");

  // Escape dismisses (focus held, dropdown gone).
  await pressKey("Escape");
  await sleep(300);
  record.scenario2Escape = await barState();
  console.log("after Escape:", JSON.stringify(record.scenario2Escape));
  if (record.scenario2Escape.listboxOpen || record.scenario2Escape.expanded === "true") {
    throw new Error("Escape must dismiss the dropdown");
  }
  if (!record.scenario2Escape.focused) throw new Error("Escape keeps the bar focused");

  // Refocus re-expands (a real blur, then a fresh real focus).
  record.scenario2Blur = await blurBar();
  const focus2b = await focusBar();
  await sleep(300);
  record.scenario2Refocus = await barState();
  console.log("after refocus:", JSON.stringify(record.scenario2Refocus));
  if (!record.scenario2Refocus.listboxOpen) throw new Error("refocus re-expands");
  record.scenario2FocusRoute = focus2b.route;

  // Typing closes (the paste journey, never filtering).
  await setBar("https://fix");
  await sleep(300);
  record.scenario2Typing = await barState();
  console.log("typing:", JSON.stringify(record.scenario2Typing));
  if (record.scenario2Typing.listboxOpen || record.scenario2Typing.expanded === "true") {
    throw new Error("a non-empty bar must not keep the dropdown open");
  }

  // — ③ the keyboard contract: arrows + Enter commit + focus retention —
  console.log("=== (3) keyboard: arrows, Enter commit, focus retention ===");
  await setBar("");
  await sleep(300);
  if (!(await containerState()).menuFocused) {
    // The empty text re-derives the open arm only while focus holds.
    await focusBar();
  }
  await sleep(200);
  await pressKey("ArrowDown");
  await sleep(200);
  record.scenario3Arrow1 = await barState();
  console.log("ArrowDown #1:", JSON.stringify(record.scenario3Arrow1));
  await pressKey("ArrowDown");
  await sleep(200);
  record.scenario3Arrow2 = await barState();
  console.log("ArrowDown #2:", JSON.stringify(record.scenario3Arrow2));
  const controls = record.scenario3Arrow2.controls;
  if (
    !controls ||
    record.scenario3Arrow2.activedescendant !== `${controls}-opt-1` ||
    record.scenario3Arrow2.rows[1]?.selected !== "true" ||
    !record.scenario3Arrow2.focused
  ) {
    throw new Error(`unexpected active state: ${JSON.stringify(record.scenario3Arrow2)}`);
  }
  await screenshot("u14-h1-keyboard-active.png");

  // Enter commits the active entry (row 1 = the gallery URL), fills the
  // bar through the text-set path, closes the dropdown, keeps the focus.
  await pressKey("Enter");
  await sleep(300);
  record.scenario3Commit = await barState();
  console.log("after Enter commit:", JSON.stringify(record.scenario3Commit));
  if (
    record.scenario3Commit.value !== GALLERY_URL ||
    record.scenario3Commit.listboxOpen ||
    record.scenario3Commit.expanded === "true" ||
    !record.scenario3Commit.focused
  ) {
    throw new Error(`unexpected commit state: ${JSON.stringify(record.scenario3Commit)}`);
  }
  await screenshot("u14-h1-selected-filled.png");

  // The follow-up Enter previews it (the re-paste is paste-then-Enter).
  await pressKey("Enter");
  await waitFor(
    `document.body.innerText.includes(${JSON.stringify(GALLERY_TITLE)})`,
    "the re-pasted gallery preview",
  );
  await sleep(400);
  await screenshot("u14-h1-enter-preview.png");
  console.log("re-paste previewed (Enter on the filled bar)");

  // — ④ a focused bar that already holds text never expands —
  console.log("=== (4) non-empty focus never expands ===");
  record.scenario4Blur = await blurBar();
  console.log("after blur:", JSON.stringify(record.scenario4Blur.state));
  const focus4 = await focusBar();
  await sleep(300);
  record.scenario4FocusedNonEmpty = await containerState();
  record.scenario4Bar = await barState();
  console.log("focused non-empty:", JSON.stringify(record.scenario4FocusedNonEmpty));
  if (
    record.scenario4FocusedNonEmpty.menuFocused !== "true" ||
    record.scenario4FocusedNonEmpty.menuOpen !== "false" ||
    record.scenario4Bar.listboxOpen ||
    record.scenario4Bar.expanded === "true"
  ) {
    throw new Error(
      `a focused non-empty bar must not expand: ${JSON.stringify(record.scenario4FocusedNonEmpty)}`,
    );
  }
  await screenshot("u14-h1-nonempty-closed.png");
  record.scenario4FocusRoute = focus4.route;

  // — ⑤ the re-recognition floats the re-pasted URL to the head —
  console.log("=== (5) re-recognition floats to the head ===");
  await setBar("");
  await sleep(300);
  const open5 = (await containerState()).menuOpen;
  if (open5 !== "true") {
    const focus5 = await focusBar();
    record.scenario5FocusRoute = focus5.route;
  }
  await sleep(200);
  record.scenario5 = await barState();
  console.log("after re-recognition:", JSON.stringify(record.scenario5));
  const rows5 = record.scenario5.rows.map((row) => row.url);
  if (rows5[0] !== GALLERY_URL || rows5[1] !== AUTHOR_URL || rows5[2] !== VIDEO_URL) {
    throw new Error(`unexpected float-up order: ${JSON.stringify(record.scenario5.rows)}`);
  }
  await screenshot("u14-h1-float-up.png");

  writeFileSync(RECORD_PATH, JSON.stringify(record, null, 2));
  console.log(`record: ${RECORD_PATH}`);
  ws.close();
}

main().catch((error) => {
  console.error("Fatal:", error);
  process.exit(1);
});

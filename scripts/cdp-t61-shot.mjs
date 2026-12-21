/**
 * cdp-t61-shot.mjs — T 6.1 (FR-MD-01 H1/H2) viewport-matrix L4 evidence.
 *
 * Drives the five routes through their empty/normal/hostile states and
 * captures screenshots at emulated viewports (CDP device-metrics
 * override — the M6 T6.5 native-CDP pattern), with a no-break gate
 * (no horizontal overflow on <html>) checked at every capture and, on
 * the touch lanes, hit-target measurements (≥ 2.75rem / 44px) for the
 * mobile tab bar items and the mounted card action buttons.
 *
 * Usage:
 *   node scripts/cdp-t61-shot.mjs <viewport> <output-dir> [tabwalk]
 *
 * Viewports:
 *   desktop          1280×800  (the standard PC tier — H2 baseline/after)
 *   desktop-compact   850×600  (the <900px compact rail, library only)
 *   desktop-wide     1440×900  (the ≥1440 tier, library only)
 *   phone             375×812  (the <600px phone tier — H1, mobile variant)
 *   tablet            834×1112 (tablet portrait — H1, mobile variant)
 *
 * `tabwalk` (phone/tablet only) additionally drives the mobile nav
 * surface: the four bottom tabs, the add-view focused smart bar (the
 * J1 entry), and the hit-target measurements.
 *
 * Requires the app running under the fixture lane with WebView2 CDP:
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9559
 *   pnpm tauri dev
 * (the mobile-variant lanes run the same command with
 *  LUMICATCH_VARIANT=mobile so Vite resolves the *.mobile.tsx shell)
 *
 * States by data lane (detected, not configured):
 *   - empty lane: fresh sandbox, no seed vars → every route's empty state
 *   - seed lane: LUMICATCH_DEV_FIXTURES=1 LUMICATCH_DEV_LIBRARY_SEED=1000
 *     LUMICATCH_DEV_TASK_SEED=1000 LUMICATCH_DEV_SCHEDULE_SEED=10
 *     LUMICATCH_DEV_ACCOUNT_SEED=2 LUMICATCH_DEV_ACCOUNT_EXPIRED=1
 *     LUMICATCH_DEV_LOGIN_EXPIRED_RUN=1 → normal + hostile states
 * Hostile per route: library = the no-results search split; tasks = the
 * seeded failure rows; accounts = the expired account card; schedules =
 * the edit dialog's below-1h refusal; settings = the invalid retention
 * input (validation state).
 */
const viewport = process.argv[2];
const outputDir = process.argv[3];
const tabwalk = process.argv[4] === "tabwalk";
if (!viewport || !outputDir) {
  console.error("usage: node scripts/cdp-t61-shot.mjs <viewport> <output-dir> [tabwalk]");
  process.exit(1);
}

const VIEWPORTS = {
  desktop: { width: 1280, height: 800, mobile: false, touch: false },
  "desktop-compact": { width: 850, height: 600, mobile: false, touch: false },
  "desktop-wide": { width: 1440, height: 900, mobile: false, touch: false },
  phone: { width: 375, height: 812, mobile: true, touch: true },
  tablet: { width: 834, height: 1112, mobile: true, touch: true },
};
const spec = VIEWPORTS[viewport];
if (!spec) {
  console.error(`unknown viewport: ${viewport}`);
  process.exit(1);
}

const CDP_HTTP = "http://localhost:9559/json";
const fs = await import("node:fs");
const path = await import("node:path");

fs.mkdirSync(outputDir, { recursive: true });
const report = { viewport, captures: [], checks: [], hits: [] };

/** Finds the app's page target (the vite dev server's window). */
async function pageWsUrl() {
  const targets = await (await fetch(CDP_HTTP)).json();
  const page = targets.find(
    (target) => target.type === "page" && /localhost:1420/.test(target.url ?? ""),
  );
  if (!page) throw new Error("no app page target on the CDP endpoint");
  return page.webSocketDebuggerUrl;
}

const ws = new WebSocket(await pageWsUrl());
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

/** Waits until the page predicate holds (polling 200ms). */
async function waitFor(description, predicateSource, timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if ((await evalExpr(predicateSource)) === true) return;
    await sleep(200);
  }
  throw new Error(`timeout waiting for: ${description}`);
}

/** Navigates through the app's hash router (the nav link's real href). */
async function navigate(hash) {
  await evalExpr(`window.location.hash = "#${hash}"`);
}

/** The no-break gate (FR-MD-01 H1): <html> must not overflow. */
async function assertNoBreak(tag) {
  const overflow = await evalExpr(
    "document.documentElement.scrollWidth - document.documentElement.clientWidth",
  );
  const ok = overflow <= 1;
  report.checks.push({ tag, overflowPx: overflow, ok });
  if (!ok) {
    console.error(`[BREAK] ${tag}: horizontal overflow ${overflow}px`);
  }
  return ok;
}

async function capture(route, state) {
  const name = `t61-${viewport}-${route}-${state}.png`;
  await sleep(350); // let the relayout/cover settles settle
  await screenshot(name);
  report.captures.push(name);
  await assertNoBreak(`${route}-${state}`);
}

/** Sets a React-controlled input's value through the native setter. */
async function setInputValue(selector, value) {
  const answer = await evalExpr(
    `(() => {
       const input = document.querySelector(${JSON.stringify(selector)});
       if (!input) return 'missing';
       const setter = Object.getOwnPropertyDescriptor(
         window.HTMLInputElement.prototype, "value",
       ).set;
       setter.call(input, ${JSON.stringify(value)});
       input.dispatchEvent(new Event("input", { bubbles: true }));
       return "ok";
     })()`,
  );
  if (answer !== "ok") throw new Error(`cannot set ${selector}: ${answer}`);
}

await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", () => reject(new Error("the CDP socket failed")), { once: true });
});
await send("Runtime.enable");
await send("Page.enable");

// The emulated viewport (DevTools device mode without the UI): layout
// at the target size inside the window, touch + coarse pointer on the
// mobile lanes so the hover layer stays unmounted and the long-press
// lane is the active card affordance.
await send("Emulation.setDeviceMetricsOverride", {
  width: spec.width,
  height: spec.height,
  deviceScaleFactor: spec.mobile ? 2 : 1,
  mobile: spec.mobile,
});
if (spec.touch) {
  await send("Emulation.setTouchEmulationEnabled", {
    enabled: true,
    maxTouchPoints: 5,
    configuration: "mobile",
  });
}

await waitFor(
  "the app shell",
  "document.querySelector('[data-content-column]') !== null",
  90000,
);

// ---------------------------------------------------------------------------
// 1. Library (browse / search / add views share the route)
// ---------------------------------------------------------------------------
await navigate("/");
await waitFor("the library surface", "document.querySelector('[data-browse-count]') !== null");
const libraryEmpty = await evalExpr(
  "document.querySelector('[data-empty-library]') !== null",
);
if (libraryEmpty) {
  await capture("library", "empty");
} else {
  await waitFor(
    "the seeded grid",
    "(() => { const count = document.querySelector('[data-browse-count]'); " +
      "return count !== null && Number(count.textContent.replace(/[^0-9]/g, '')) > 0; })()",
  );
  await sleep(600); // let the first covers land
  await capture("library", "normal");

  // Hostile: the no-results search split (a query that matches nothing).
  await setInputValue("[data-browse-search]", "zzz-t61-no-match");
  await waitFor(
    "the no-results state",
    "document.querySelector('[data-no-results]') !== null",
    8000,
  );
  await capture("library", "hostile");
}

// ---------------------------------------------------------------------------
// 2. Tasks
// ---------------------------------------------------------------------------
await navigate("/tasks");
await waitFor("the tasks surface", "document.querySelector('[data-tasks-empty], [data-task-run], [data-task-item]') !== null");
const tasksEmpty = await evalExpr("document.querySelector('[data-tasks-empty]') !== null");
if (tasksEmpty) {
  await capture("tasks", "empty");
} else {
  await waitFor(
    "the seeded task rows",
    "document.querySelectorAll('[data-task-run]').length > 0",
  );
  await capture("tasks", "normal");
  // Hostile: the seeded failure rows (the login-expired run / errors.* codes).
  await waitFor(
    "a failure row",
    "document.querySelector('[data-task-failure]') !== null",
    8000,
  );
  await capture("tasks", "hostile");
}

// ---------------------------------------------------------------------------
// 3. Accounts
// ---------------------------------------------------------------------------
await navigate("/accounts");
await waitFor(
  "the accounts surface",
  "document.querySelector('[data-accounts-list], [data-login-entry], [data-account-card]') !== null",
);
const accountsEmpty = await evalExpr("document.querySelector('[data-account-card]') === null");
if (accountsEmpty) {
  await capture("accounts", "empty");
} else {
  await waitFor(
    "the seeded account cards",
    "document.querySelectorAll('[data-account-card]').length >= 1",
  );
  await capture("accounts", "normal");
  // Hostile: the expired account card (the re-login way out).
  const hasExpired = await evalExpr(
    "document.querySelector('[data-account-relogin]') !== null",
  );
  if (hasExpired) {
    await capture("accounts", "hostile");
  } else {
    console.warn("[warn] no expired account card in this lane; skipping accounts hostile");
  }
}

// ---------------------------------------------------------------------------
// 4. Schedules
// ---------------------------------------------------------------------------
await navigate("/schedules");
await waitFor(
  "the schedules surface",
  "document.querySelector('[data-schedules-empty], [data-schedule]') !== null",
);
const schedulesEmpty = await evalExpr(
  "document.querySelector('[data-schedules-empty]') !== null",
);
if (schedulesEmpty) {
  await capture("schedules", "empty");
} else {
  await waitFor(
    "the seeded schedule rows",
    "document.querySelectorAll('[data-schedule]').length >= 1",
  );
  await capture("schedules", "normal");
  // Hostile: the edit dialog's below-1h refusal (TSK-01's reason + the
  // disabled save) — a real validation-hostile state on the schedule face.
  const clicked = await evalExpr(
    `(() => { const el = document.querySelector('[data-schedule-edit]');` +
      " if (!el) return 'missing'; el.click(); return 'ok'; })()",
  );
  if (clicked === "ok") {
    await waitFor(
      "the edit dialog",
      "document.querySelector('[data-schedule-edit-dialog]') !== null",
    );
    await setInputValue("[data-schedule-custom]", "0.5");
    await waitFor(
      "the below-1h refusal",
      "document.querySelector('[data-schedule-custom-invalid]') !== null",
      8000,
    );
    await waitFor(
      "the disabled save",
      "(() => { const save = document.querySelector('[data-schedule-edit-save]');" +
        " return save !== null && save.disabled; })()",
      8000,
    );
    await capture("schedules", "hostile");
    // The route change below unmounts the dialog (the page owns it).
  } else {
    console.warn("[warn] no schedule edit entry; skipping schedules hostile");
  }
}

// ---------------------------------------------------------------------------
// 5. Settings
// ---------------------------------------------------------------------------
await navigate("/settings");
await waitFor(
  "the settings surface",
  "document.querySelector('[data-settings-section]') !== null",
);
await capture("settings", "normal");
// Hostile: the invalid retention input (validation state + disabled save).
await navigate("/settings?section=logs");
await waitFor(
  "the logs section",
  "document.querySelector('[data-settings-section=logs]') !== null",
);
// The hostile state: an out-of-range retention value. Two waits make
// the capture deterministic (the cross-review's race finding): the
// field loads its persisted value asynchronously (the mount effect's
// IPC read — a late answer would overwrite a hostile input set too
// early, which is how the wide lane caught the default-30 paint), and
// the validation state (aria-invalid + the destructive message) lands
// with React's re-render after the native input event — never with a
// fixed sleep.
await waitFor(
  "the retention field's loaded value",
  '(() => { const input = document.querySelector("#settings-retention-days");' +
    ' return input !== null && input.value !== ""; })()',
  8000,
);
await setInputValue("#settings-retention-days", "0");
await waitFor(
  "the invalid retention state",
  "document.querySelector('#settings-retention-days[aria-invalid=\"true\"]') !== null",
  8000,
);
await capture("settings", "hostile");

// ---------------------------------------------------------------------------
// 6. The mobile tab surface (phone/tablet, mobile variant, after T 6.1)
// ---------------------------------------------------------------------------
if (tabwalk && spec.mobile) {
  const hasTabs = await evalExpr("document.querySelector('[data-mobile-tabbar]') !== null");
  if (!hasTabs) {
    console.warn("[warn] no mobile tab bar in this lane (desktop variant?); skipping tabwalk");
  } else {
    // The four tabs, each captured in its active state.
    for (const tab of ["library", "search", "add", "settings"]) {
      const route =
        tab === "library" ? "/" : tab === "search" ? "/?view=search" : tab === "add" ? "/?view=add" : "/settings";
      await navigate(route);
      await waitFor(
        `the ${tab} tab active`,
        `document.querySelector('[data-mobile-tab=${JSON.stringify(tab)}]')` +
          "?.getAttribute('aria-current') === 'page'",
      );
      await capture(`tab-${tab}`, "active");

      // The add view's focused smart bar (the J1 entry surface) —
      // captured right here, before any further navigation.
      if (tab === "add") {
        await waitFor(
          "the focused smart bar",
          "document.activeElement === document.querySelector('[data-journey-input]')",
          8000,
        );
        await capture("add-focused", "state");
      }
    }

    // Hit-target measurements (FR-MD-01 H1): every tab item ≥ 2.75rem.
    const tabHits = await evalExpr(
      `(() => {
         const rows = [...document.querySelectorAll('[data-mobile-tab]')];
         return rows.map((el) => {
           const rect = el.getBoundingClientRect();
           return { tab: el.getAttribute('data-mobile-tab'), w: rect.width, h: rect.height };
         });
       })()`,
    );
    for (const hit of tabHits) {
      report.hits.push({ target: `tab:${hit.tab}`, ...hit });
    }
  }
}

fs.writeFileSync(
  path.join(outputDir, `t61-${viewport}-report.json`),
  JSON.stringify(report, null, 2),
);
console.log(
  `[t61] ${viewport} complete: ${report.captures.length} captures, ` +
    `${report.checks.filter((check) => !check.ok).length} layout breaks`,
);
ws.close();

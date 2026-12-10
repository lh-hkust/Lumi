/**
 * cdp-u15-h1 — T U.15's U15-H1 L4 live drive (UX-R1-09: the settings page's
 * lit-up sections).
 *
 * Scenarios against a `pnpm tauri dev` lane with LUMICATCH_DEV_FIXTURES=1
 * (the fixture platform — scenario ⑦'s preview) and LUMICATCH_DATA_DIR
 * redirected to a FRESH sandbox (a fresh sandbox IS the "nothing persisted
 * yet" state scenario ② needs; pass the same directory to this script in
 * the environment — it reads the sandbox database behind the shots):
 *
 *   ① every section of the navigation renders its own panel,
 *   ② the empty state: download / content on a fresh install (the
 *      documented defaults, no row stored),
 *   ③ the normal state: edits through the real controls persist — the
 *      concurrency limit, the redownload switch, the content switches,
 *      the quality, the naming template, the window-close behavior — and
 *      the values read back from the sandbox database agree,
 *   ④ the hostile states: a locked database (the write fails after the
 *      engine's busy timeout → the section reverts and reports inline), an
 *      illegal naming template (the engine refuses it, nothing is written),
 *      a corrupted row (the engine's tolerant read keeps the section up),
 *   ⑤ the values survive a reload (FR-SH-11-A1's live half; the
 *      restart half is the Rust suite's store-reopen tests),
 *   ⑥ the guidance sections: explanation only — no switch, select, or
 *      input — with the account / schedules links to the owning pages,
 *   ⑦ the A1 seed: the library page's J1 options drawer opens on the
 *      persisted defaults.
 *
 * A machine-readable record (u15-h1-record.json) captures the DOM-read
 * values and the sandbox rows behind every shot; the script exits
 * non-zero when any check fails (the shots are still written).
 *
 * Usage:
 *   LUMICATCH_DATA_DIR=<the dev lane's sandbox> node scripts/cdp-u15-h1.mjs
 * (the WebView2 CDP endpoint on 9559).
 */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";

const CDP_HTTP = "http://localhost:9559/json";
const EVIDENCE_DIR = "D:/Onebox/AI-Builder/lumicatch-project/phases/evidence/ux-r3";
const RECORD_PATH = `${EVIDENCE_DIR}/u15-h1-record.json`;
const DATA_DIR = process.env.LUMICATCH_DATA_DIR;

if (!DATA_DIR) {
  console.error("LUMICATCH_DATA_DIR is required — the dev lane's sandbox directory");
  process.exit(2);
}
const DB_PATH = `${DATA_DIR.replace(/[\\/]+$/, "")}/lumicatch.db`;

// The viewport every shot is taken at: taller than the default window so
// each section is captured whole (the longest panel, content, is ~700px).
const SHOT_WIDTH = 960;
const SHOT_HEIGHT = 1000;

const SECTION_ORDER = [
  "general",
  "download",
  "content",
  "account",
  "schedules",
  "notifications",
  "logs",
  "about",
];
const SWITCH_KEYS = ["video", "cover", "music", "avatar", "metadata_json"];
const FIXTURE_VIDEO_URL = "https://fixture.local/video/demo";
const SAVED_TEMPLATE = "{date}_{author}_{id}";

const packageVersion = JSON.parse(
  readFileSync(new URL("../package.json", import.meta.url), "utf8"),
).version;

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

  // The sandbox database behind the shots (a second connection on the same
  // file — WAL, the mode the app itself runs in).
  const db = new DatabaseSync(DB_PATH);
  const row = (key) => db.prepare("SELECT value FROM settings WHERE key = ?").get(key)?.value ?? null;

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
  await new Promise((resolve) => ws.addEventListener("open", resolve, { once: true }));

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
    writeFileSync(`${EVIDENCE_DIR}/${name}`, Buffer.from(reply.result.data, "base64"));
    console.log(`shot: ${name}`);
  };

  /** Polls a probe expression until it answers truthy (the settled signals). */
  const waitFor = async (probe, label, attempts = 60) => {
    for (let attempt = 0; attempt < attempts; attempt += 1) {
      const value = await evalExpr(probe);
      if (value) return value;
      await sleep(250);
    }
    throw new Error(`timeout waiting for: ${label}`);
  };

  const record = {
    task: "T U.15 — U15-H1 L4 (UX-R1-09, the settings page's lit-up sections)",
    capturedAt: new Date().toISOString(),
    viewport: { width: SHOT_WIDTH, height: SHOT_HEIGHT, note: "CDP device-metrics override so each section is captured whole" },
    database: DB_PATH,
    appVersion: packageVersion,
    checks: [],
    shots: [],
    states: {},
  };

  /** One named check: records the observed value and whether it equals the expectation. */
  const check = (name, observed, expected) => {
    const pass = JSON.stringify(observed) === JSON.stringify(expected);
    record.checks.push({ name, pass, observed, expected });
    if (!pass) console.error(`CHECK FAILED: ${name}\n  observed: ${JSON.stringify(observed)}\n  expected: ${JSON.stringify(expected)}`);
    return pass;
  };

  const shot = async (name) => {
    await screenshot(name);
    record.shots.push(name);
  };

  // — settings-page drive primitives —
  const goTo = async (section) => {
    await evalExpr(`(() => { location.hash = ${JSON.stringify(`#/settings?section=${section}`)}; return location.hash; })()`);
    await waitFor(
      `document.querySelector('[data-settings-section=${JSON.stringify(section)}]') !== null`,
      `the ${section} panel`,
    );
  };

  /** The section's DOM-read state (the controls' own values, never the store's). */
  const sectionState = (section) =>
    evalExpr(`(() => {
      const root = document.querySelector('[data-settings-section=${JSON.stringify(section)}]');
      if (!root) return null;
      const q = (sel) => root.querySelector(sel);
      const checked = (sel) => q(sel)?.getAttribute("aria-checked") ?? null;
      const value = (sel) => q(sel)?.value ?? null;
      // The guards (the last enabled content switch) disable a control by
      // design — busy is read from the controls no guard ever disables.
    const live = Array.from(root.querySelectorAll("select, input:not([readonly]):not([aria-hidden])"));
      return {
        heading: q("h2")?.textContent ?? null,
        alert: q('[role="alert"]')?.textContent ?? null,
        status: q('[role="status"]')?.textContent ?? null,
        busy: live.some((el) => el.disabled),
        interactiveControls: root.querySelectorAll("select, input:not([aria-hidden]), textarea, button[role=switch]").length,
        links: Array.from(root.querySelectorAll("a")).map((a) => ({ href: a.getAttribute("href"), text: a.textContent })),
        concurrency: value("#settings-concurrency"),
        redownload: checked("#settings-redownload-missing"),
        libraryDirectory: q("input[readonly]")?.value ?? null,
        libraryDirectoryPlaceholder: q("input[readonly]")?.placeholder ?? null,
        switches: Object.fromEntries(${JSON.stringify(SWITCH_KEYS)}.map((key) => [key, checked("#settings-content-" + key)])),
        quality: value("#settings-quality"),
        template: value("#settings-naming-template"),
        templateInvalid: q("#settings-naming-template")?.getAttribute("aria-invalid") ?? null,
        preview: q("code")?.textContent ?? null,
        closeBehavior: value("#settings-close-behavior"),
        about: Object.fromEntries(Array.from(root.querySelectorAll("[data-settings-about]")).map((el) => [el.getAttribute("data-settings-about"), el.textContent])),
      };
    })()`);

  /**
   * Waits until the section rendered and its first read landed: no control
   * is disabled — counting only the select and text controls (the content
   * section keeps its last enabled switch disabled by design, and its Save
   * button while the template is unchanged).
   */
  const settled = (section) =>
    waitFor(
      `(() => { const root = document.querySelector('[data-settings-section=${JSON.stringify(section)}]'); if (!root) return false; return !Array.from(root.querySelectorAll("select, input:not([readonly]):not([aria-hidden])")).some((el) => el.disabled); })()`,
      `the ${section} panel to settle`,
    );
  const setSelect = (id, value) =>
    evalExpr(`(() => {
      const el = document.getElementById(${JSON.stringify(id)});
      if (!el || el.disabled) return { ok: false, reason: "missing or disabled" };
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event("change", { bubbles: true }));
      return { ok: true, value: el.value };
    })()`);

  const click = (selector) =>
    evalExpr(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el || el.disabled) return { ok: false, reason: "missing or disabled" };
      el.click();
      return { ok: true };
    })()`);

  const setTemplateInput = (value) =>
    evalExpr(`(() => {
      const el = document.getElementById("settings-naming-template");
      if (!el || el.disabled) return { ok: false, reason: "missing or disabled" };
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event("input", { bubbles: true }));
      return { ok: true, value: el.value };
    })()`);

  await send("Emulation.setDeviceMetricsOverride", {
    width: SHOT_WIDTH,
    height: SHOT_HEIGHT,
    deviceScaleFactor: 0,
    mobile: false,
  });

  // — ⓪ preconditions: the fresh sandbox stores none of the lit-up keys —
  const FRESH_KEYS = [
    "download.concurrency",
    "download.redownload_missing",
    ...SWITCH_KEYS.map((key) => `download.${key}`),
    "download.quality",
    "download.naming_template",
    "shell.close_behavior",
  ];
  const freshRows = Object.fromEntries(FRESH_KEYS.map((key) => [key, row(key)]));
  record.states.freshRows = freshRows;
  check("precondition: a fresh sandbox stores none of the lit-up keys", Object.values(freshRows).every((value) => value === null), true);

  // — ① every section renders its own panel —
  for (const section of SECTION_ORDER) {
    await goTo(section);
    check(`① ?section=${section} renders the ${section} panel`, await evalExpr(`document.querySelector('[data-settings-section=${JSON.stringify(section)}]') !== null`), true);
  }

  // — ② the empty state —
  await goTo("general");
  await settled("general");
  record.states.generalFresh = await sectionState("general");
  check("② fresh: the close behavior is the documented default (hide)", record.states.generalFresh.closeBehavior, "hide");
  check("② fresh: the close-behavior row is unset", row("shell.close_behavior"), null);
  await shot("u15-h1-01-general-close-behavior.png");

  await goTo("download");
  await settled("download");
  record.states.downloadFresh = await sectionState("download");
  check("② fresh: the concurrency limit is the spec default 3", record.states.downloadFresh.concurrency, "3");
  check("② fresh: the redownload switch is off", record.states.downloadFresh.redownload, "false");
  check(
    "② fresh: the library location resolves to the sandbox default",
    typeof record.states.downloadFresh.libraryDirectory === "string" && record.states.downloadFresh.libraryDirectory.length > 0,
    true,
  );
  await shot("u15-h1-02-download-fresh.png");

  await goTo("content");
  await settled("content");
  record.states.contentFresh = await sectionState("content");
  check("② fresh: only the video switch is on (FR-DL-08-A1)", record.states.contentFresh.switches, {
    video: "true",
    cover: "false",
    music: "false",
    avatar: "false",
    metadata_json: "false",
  });
  check("② fresh: the quality is the highest tier", record.states.contentFresh.quality, "highest");
  check("② fresh: the template is the default", record.states.contentFresh.template, "{date}_{title}_{id}");
  check("② fresh: the last enabled switch renders disabled (the guard)", await evalExpr(`document.getElementById("settings-content-video").disabled`), true);
  await shot("u15-h1-03-content-fresh.png");

  // — ⑥ the guidance sections (checked here on the fresh lane too) —
  for (const [section, file] of [
    ["account", "u15-h1-04-account-guide.png"],
    ["schedules", "u15-h1-05-schedules-guide.png"],
    ["notifications", "u15-h1-06-notifications-guide.png"],
  ]) {
    await goTo(section);
    const state = await sectionState(section);
    record.states[`${section}Guide`] = state;
    check(`⑥ ${section}: no interactive control (no fake switch)`, state.interactiveControls, 0);
    check(`⑥ ${section}: its own explanation renders`, typeof state.heading === "string" && state.heading.length > 0, true);
    await shot(file);
  }
  check("⑥ account links to the accounts page (the hash router's href)", record.states.accountGuide.links.map((link) => link.href), ["#/accounts"]);
  check("⑥ schedules links to the schedules page (the hash router's href)", record.states.schedulesGuide.links.map((link) => link.href), ["#/schedules"]);
  check("⑥ notifications has no page to link to", record.states.notificationsGuide.links, []);

  await goTo("about");
  record.states.about = await sectionState("about");
  check("about states the bundle's version", record.states.about.about.version, packageVersion);
  check("about states the build channel (the dev lane)", record.states.about.about.build, "开发版");
  await shot("u15-h1-07-about.png");

  // — ③ the normal state: edits through the real controls —
  await goTo("general");
  await settled("general");
  await setSelect("settings-close-behavior", "exit");
  await settled("general");
  record.states.generalExit = await sectionState("general");
  check("③ the close-behavior select shows the choice", record.states.generalExit.closeBehavior, "exit");
  check("③ the close-behavior row holds the choice (the shell reads it at the next close)", row("shell.close_behavior"), "exit");
  await shot("u15-h1-08-general-close-exit.png");
  // Back to the default: the lane must not exit on the window close at teardown.
  await setSelect("settings-close-behavior", "hide");
  await settled("general");
  check("③ switching back lands too", row("shell.close_behavior"), "hide");

  await goTo("download");
  await settled("download");
  await setSelect("settings-concurrency", "5");
  await settled("download");
  await click("#settings-redownload-missing");
  await settled("download");
  record.states.downloadEdited = await sectionState("download");
  check("③ the concurrency select shows 5", record.states.downloadEdited.concurrency, "5");
  check("③ the concurrency row holds 5", row("download.concurrency"), "5");
  check("③ the redownload switch is on", record.states.downloadEdited.redownload, "true");
  check("③ the redownload row holds 1", row("download.redownload_missing"), "1");
  check("③ no failure is reported", record.states.downloadEdited.alert, null);
  await shot("u15-h1-09-download-edited.png");

  await goTo("content");
  await settled("content");
  await click("#settings-content-cover");
  await settled("content");
  await click("#settings-content-music");
  await settled("content");
  await setSelect("settings-quality", "720p");
  await settled("content");
  await setTemplateInput(SAVED_TEMPLATE);
  await click('[data-settings-section="content"] button[type="submit"]');
  await waitFor(
    `document.querySelector('[data-settings-section="content"] [role="status"]') !== null`,
    "the saved confirmation",
  );
  record.states.contentEdited = await sectionState("content");
  check("③ the switches landed (cover, music on)", record.states.contentEdited.switches, {
    video: "true",
    cover: "true",
    music: "true",
    avatar: "false",
    metadata_json: "false",
  });
  check("③ the edited switch rows landed (an untouched key stores no row)", SWITCH_KEYS.map((key) => row(`download.${key}`)), [null, "1", "1", null, null]);
  check("③ the quality select shows 720p", record.states.contentEdited.quality, "720p");
  check("③ the quality row holds 720p", row("download.quality"), "720p");
  check("③ the template saved and confirms", [record.states.contentEdited.template, record.states.contentEdited.status], [SAVED_TEMPLATE, "已保存"]);
  check("③ the template row holds the saved template", row("download.naming_template"), SAVED_TEMPLATE);
  check("③ the engine's location preview renders", typeof record.states.contentEdited.preview === "string" && record.states.contentEdited.preview.length > 0, true);
  await shot("u15-h1-10-content-edited.png");

  // — ④a the hostile state: an illegal naming template (the engine refuses) —
  await setTemplateInput("{bogus}_{id}");
  await click('[data-settings-section="content"] button[type="submit"]');
  await waitFor(
    `document.querySelector('[data-settings-section="content"] [role="alert"]') !== null`,
    "the refused-template alert",
  );
  await settled("content");
  record.states.contentHostileTemplate = await sectionState("content");
  check("④a the refusal is reported inline", record.states.contentHostileTemplate.alert, "命名模板无效，请修改模板后重试");
  check("④a the field is marked invalid", record.states.contentHostileTemplate.templateInvalid, "true");
  check("④a nothing was written over the saved template", row("download.naming_template"), SAVED_TEMPLATE);
  await shot("u15-h1-11-content-hostile-invalid-template.png");
  // Leave the draft: restore the field to the saved template.
  await setTemplateInput(SAVED_TEMPLATE);

  // — ④b the hostile state: a locked database (a failed write) —
  await goTo("download");
  await settled("download");
  db.exec("BEGIN IMMEDIATE"); // the script's connection holds the write lock
  let lockHeld = true;
  try {
    await click("#settings-redownload-missing"); // asks to turn the switch OFF
    // The engine's SQLite busy timeout is 5 s: the write fails after it.
    await waitFor(
      `document.querySelector('[data-settings-section="download"] [role="alert"]') !== null`,
      "the failed-write alert (the engine's 5 s busy timeout)",
      80,
    );
    await settled("download");
  } finally {
    db.exec("ROLLBACK");
    lockHeld = false;
  }
  record.states.downloadHostileLocked = await sectionState("download");
  check("④b the failed write is reported inline", record.states.downloadHostileLocked.alert, "设置未能保存，已恢复为之前的值。");
  check("④b the switch reverted to the value in effect", record.states.downloadHostileLocked.redownload, "true");
  check("④b the stored row is unchanged", row("download.redownload_missing"), "1");
  await shot("u15-h1-12-download-hostile-locked-db.png");
  check("④b the lock was released", lockHeld, false);
  // Recovery: the same edit succeeds once the lock is gone.
  await click("#settings-redownload-missing");
  await settled("download");
  check("④b after the lock is gone the same edit lands", row("download.redownload_missing"), "0");
  await click("#settings-redownload-missing");
  await settled("download");
  check("④b (and back on)", row("download.redownload_missing"), "1");

  // — ④c the hostile state: a corrupted row (the engine's tolerant read) —
  db.prepare("UPDATE settings SET value = ? WHERE key = ?").run("maybe", "download.cover");
  record.states.corruptedRow = { "download.cover": row("download.cover") };
  await goTo("content");
  await settled("content");
  record.states.contentHostileRow = await sectionState("content");
  check("④c the corrupted row is in the database", record.states.corruptedRow["download.cover"], "maybe");
  check("④c the section stays up and reads the key's default", record.states.contentHostileRow.switches.cover, "false");
  check("④c the other switches are unaffected", record.states.contentHostileRow.switches.music, "true");
  await shot("u15-h1-13-content-hostile-corrupted-row.png");
  // Repair through the real control: the write replaces the corrupted text.
  await click("#settings-content-cover");
  await settled("content");
  check("④c the real control repairs the row", row("download.cover"), "1");

  // — ⑤ the values survive a reload —
  await send("Page.reload");
  await sleep(1500);
  await waitFor(`document.querySelector('[data-settings-section]') !== null`, "the settings page after the reload", 80);
  await goTo("download");
  await settled("download");
  record.states.downloadAfterReload = await sectionState("download");
  check("⑤ after the reload: the concurrency limit", record.states.downloadAfterReload.concurrency, "5");
  check("⑤ after the reload: the redownload switch", record.states.downloadAfterReload.redownload, "true");
  await shot("u15-h1-14-download-after-reload.png");
  await goTo("content");
  await settled("content");
  record.states.contentAfterReload = await sectionState("content");
  check("⑤ after the reload: the switches", record.states.contentAfterReload.switches, {
    video: "true",
    cover: "true",
    music: "true",
    avatar: "false",
    metadata_json: "false",
  });
  check("⑤ after the reload: the quality and the template", [record.states.contentAfterReload.quality, record.states.contentAfterReload.template], ["720p", SAVED_TEMPLATE]);
  await goTo("general");
  await settled("general");
  check("⑤ after the reload: the close behavior", (await sectionState("general")).closeBehavior, "hide");

  // — ⑦ the A1 seed: the J1 options drawer opens on the persisted defaults —
  await evalExpr(`(() => { location.hash = "#/"; return location.hash; })()`);
  await waitFor(`document.querySelector('[data-journey-input="true"]') !== null`, "the smart bar");
  await evalExpr(`(() => {
    const input = document.querySelector('[data-journey-input="true"]');
    input.focus();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, ${JSON.stringify(FIXTURE_VIDEO_URL)});
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    return input.value;
  })()`);
  const optionsButton = `Array.from(document.querySelectorAll("button")).find((b) => b.textContent.trim() === "选项")`;
  await waitFor(`Array.from(document.querySelectorAll("button")).find((b) => b.textContent.trim() === "选项") !== undefined`, "the smart bar's options button");
  // The J1 drawer renders under the preview card only: wait for the card.
  await waitFor(
    `document.body.textContent.includes("fixture 视频样例")`,
    "the J1 preview card (the fixture video)",
  );
  await evalExpr(
    `(() => { const button = Array.from(document.querySelectorAll("button")).find((b) => b.textContent.trim() === "选项"); if (!button) return { ok: false }; button.click(); return { ok: true }; })()`,
  );

  /** The open J1 drawer's own controls (the session options it displays). */
  const drawerState = () =>
    evalExpr(`(() => {
      const template = document.querySelector('input[aria-label="命名模板"]');
      const container = template ? template.closest("div.flex-col.gap-4") : null;
      if (!container) return null;
      const switches = {};
      for (const control of container.querySelectorAll("button[role=switch]")) {
        const label = control.closest("label");
        if (label) switches[label.textContent.trim()] = control.getAttribute("aria-checked");
      }
      const qualityLabel = Array.from(container.querySelectorAll("label")).find((l) => l.querySelector("select"));
      return {
        switches,
        quality: qualityLabel ? qualityLabel.querySelector("select").value : null,
        template: template.value,
      };
    })()`);
  await waitFor(
    `document.querySelector('input[aria-label="命名模板"]') !== null`,
    "the J1 options drawer",
  );
  record.states.j1Drawer = await drawerState();
  check("⑦ the J1 drawer opens on the persisted content switches", record.states.j1Drawer.switches, {
    "视频": "true",
    "封面": "true",
    "音乐": "true",
    "头像": "false",
    "元数据 JSON": "false",
  });
  check("⑦ the J1 drawer opens on the persisted quality", record.states.j1Drawer.quality, "720p");
  check("⑦ the J1 drawer opens on the persisted template", record.states.j1Drawer.template, SAVED_TEMPLATE);
  await shot("u15-h1-15-j1-drawer-seeded.png");

  await send("Emulation.clearDeviceMetricsOverride");

  // — the record —
  record.finalRows = Object.fromEntries(FRESH_KEYS.map((key) => [key, row(key)]));
  record.summary = {
    checks: record.checks.length,
    failed: record.checks.filter((entry) => !entry.pass).length,
    shots: record.shots.length,
  };
  writeFileSync(RECORD_PATH, JSON.stringify(record, null, 2));
  console.log(`record: ${RECORD_PATH}`);
  console.log(`checks: ${record.summary.checks}, failed: ${record.summary.failed}, shots: ${record.summary.shots}`);
  ws.close();
  db.close();
  process.exit(record.summary.failed === 0 ? 0 : 1);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});

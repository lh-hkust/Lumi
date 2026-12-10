/**
 * cdp-u17a-h1 — T U.17a's U17A-H1 L4 live drive (FR-LB-10 作品标签 +
 * FR-LB-11 收藏分组, the J8 organize steps 3/4a/4b/5).
 *
 * Walks the real UI against a `pnpm tauri dev` lane seeded with
 * LUMICATCH_DEV_FIXTURES=1 + LUMICATCH_DEV_LIBRARY_SEED=1000 and
 * LUMICATCH_DATA_DIR redirected to a FRESH sandbox (a fresh sandbox starts
 * with no tag and no group — the empty states' own precondition):
 *
 *   ⓪ the empty states: the tag filter row and the groups sidebar with
 *      nothing to list yet,
 *   ① the organize mode with nothing selected (the bar's hint face),
 *   ② the multi-select with two cards chosen,
 *   ③ the tag dialog → a new tag lands on both cards and as a filter chip,
 *   ④ the tag filter hit (the grid narrows to the tagged works),
 *   ⑤ the group dialog's empty face → a new group → the sidebar row with
 *      its live count → browsing the group,
 *   ⑥ hostile: creating a group onto an existing name (`name_taken`),
 *   ⑦ the IA-05 delete confirmation (scope named) → cancel keeps the
 *      group → confirm deletes it and keeps every work,
 *   ⑧ hostile: renaming a tag onto an existing name (`name_taken`),
 *   ⑨ hostile: tagging a selection whose entry left the library behind
 *      the UI's back (`entry_not_found`; the entry's row is removed from
 *      the sandbox database out-of-band — no in-app removal path exists
 *      before FR-LB-09/T 4.8, and the sandbox is throwaway).
 *
 * Usage: node scripts/cdp-u17a-h1.mjs (the WebView2 CDP endpoint on 9559;
 * LUMICATCH_DATA_DIR names the sandbox for scenario ⑨).
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";

const CDP_HTTP = "http://localhost:9559/json";
const EVIDENCE_DIR = "D:/Onebox/AI-Builder/lumicatch-project/phases/evidence/ux-r3";
const RECORD_PATH = `${EVIDENCE_DIR}/u17a-h1-record.json`;
const SANDBOX_DB = process.env.LUMICATCH_DATA_DIR
  ? `${process.env.LUMICATCH_DATA_DIR.replace(/\\/g, "/")}/lumicatch.db`
  : null;

// The names the drive creates (the spec's own examples).
const TAG_A = "灵感";
const TAG_B = "教程";
const GROUP = "旅行合集";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findMainTarget() {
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
    if (reply.result?.exceptionDetails) {
      throw new Error(`eval threw: ${JSON.stringify(reply.result.exceptionDetails.exception)}`);
    }
    const value = reply.result?.result?.value;
    if (value === undefined) throw new Error(`eval returned nothing: ${JSON.stringify(reply.result)}`);
    return value;
  };

  const screenshot = async (name) => {
    const reply = await send("Page.captureScreenshot", { format: "png" });
    const path = `${EVIDENCE_DIR}/${name}`;
    writeFileSync(path, Buffer.from(reply.result.data, "base64"));
    console.log(`shot: ${name}`);
    return name;
  };

  /** Polls a probe until it answers truthy (the settled signals). */
  const waitFor = async (probe, label, attempts = 60) => {
    for (let attempt = 0; attempt < attempts; attempt += 1) {
      const value = await evalExpr(probe);
      if (value) return value;
      await sleep(250);
    }
    throw new Error(`timeout waiting for: ${label}`);
  };

  // — drive primitives —
  const click = (selector, index = 0) =>
    evalExpr(`(() => {
      const element = document.querySelectorAll(${JSON.stringify(selector)})[${index}];
      if (!element) return { error: "not found" };
      element.click();
      return { ok: true };
    })()`);
  const typeInto = (selector, text) =>
    evalExpr(`(() => {
      const input = document.querySelector(${JSON.stringify(selector)});
      if (!input) return { error: "not found" };
      const native = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
      native.call(input, ${JSON.stringify(text)});
      input.dispatchEvent(new Event("input", { bubbles: true }));
      return { ok: true, value: input.value };
    })()`);
  const submit = (selector) =>
    evalExpr(`(() => {
      const form = document.querySelector(${JSON.stringify(selector)});
      if (!form) return { error: "not found" };
      form.requestSubmit();
      return { ok: true };
    })()`);

  // — the page's own machine mirror —
  const state = () =>
    evalExpr(`(() => {
      const text = (selector) => document.querySelector(selector)?.textContent ?? null;
      return {
        count: text('[data-browse-count]'),
        cards: document.querySelectorAll('[data-entry-work-id]').length,
        sidebar: document.querySelector('[data-organize-sidebar]') !== null,
        sidebarEmpty: document.querySelector('[data-organize-groups-empty="true"]') !== null,
        groups: Array.from(document.querySelectorAll('[data-organize-group-row]')).map((row) => ({
          id: row.getAttribute('data-organize-group-row'),
          name: row.querySelector('[data-organize-group-name]')?.getAttribute('data-organize-group-name') ?? null,
          current: row.querySelector('[data-organize-group]')?.getAttribute('aria-current') ?? null,
        })),
        tagRowEmpty: document.querySelector('[data-tag-filter-empty="true"]') !== null,
        chips: Array.from(document.querySelectorAll('[data-tag-chip]')).map((chip) => ({
          name: chip.getAttribute('data-tag-chip'),
          active: chip.getAttribute('data-tag-active'),
        })),
        mode: document.querySelector('[data-organize-mode="true"]')?.getAttribute('aria-pressed') ?? null,
        bar: document.querySelector('[data-organize-bar="true"]')?.getAttribute('data-organize-selected-count') ?? null,
        barText: text('[data-organize-bar="true"]'),
        selectedCards: document.querySelectorAll('[data-entry-selected="true"]').length,
        taggedCards: document.querySelectorAll('[data-entry-tags]').length,
        dialog: document.querySelector('[data-organize-dialog]')?.getAttribute('data-organize-dialog') ?? null,
        optionsEmpty: document.querySelector('[data-organize-options-empty="true"]') !== null,
        options: Array.from(document.querySelectorAll('[data-organize-option]')).map((option) => ({
          option: option.getAttribute('data-organize-option'),
          state: option.getAttribute('data-organize-option-state'),
          pressed: option.getAttribute('aria-pressed'),
        })),
        error: document.querySelector('[data-organize-error]')?.getAttribute('data-organize-error') ?? null,
        errorText: text('[data-organize-error]'),
        deleteScope: text('[data-organize-delete-scope]'),
        deleteKind: document.querySelector('[data-organize-delete-kind]')?.getAttribute('data-organize-delete-kind') ?? null,
        deleteCount: document.querySelector('[data-organize-delete-count]')?.getAttribute('data-organize-delete-count') ?? null,
      };
    })()`);

  const record = { scenarios: [] };
  const note = async (name, extra = {}) => {
    const snapshot = await state();
    record.scenarios.push({ name, ...extra, state: snapshot });
    console.log(name, JSON.stringify(snapshot));
    return snapshot;
  };
  const must = (condition, message) => {
    if (!condition) throw new Error(`ASSERTION FAILED: ${message}`);
  };

  try {
    // — the seeded library settles —
    await waitFor(`document.querySelectorAll('[data-entry-work-id]').length > 0`, "the seeded grid");
    await waitFor(`document.querySelector('[data-organize-sidebar]') !== null`, "the groups sidebar");
    await sleep(500);

    // ⓪ the empty states —
    let snap = await note("0-empty-states", { shot: await screenshot("u17a-h1-01-organize-empty-states.png") });
    must(snap.tagRowEmpty, "the tag row shows its empty state");
    must(snap.sidebarEmpty, "the sidebar shows its empty state");
    must(snap.chips.length === 0 && snap.groups.length === 0, "no tag and no group on a fresh sandbox");

    // ① the organize mode, nothing selected —
    await click('[data-organize-mode="true"]');
    await waitFor(`document.querySelector('[data-organize-bar="true"]') !== null`, "the organize bar");
    snap = await note("1-mode-nothing-selected", { shot: await screenshot("u17a-h1-02-organize-mode-nothing-selected.png") });
    must(snap.mode === "true" && snap.bar === "0", "the mode is on with nothing selected");

    // ② two cards selected —
    await click("[data-organize-toggle]", 0);
    await click("[data-organize-toggle]", 1);
    await waitFor(`document.querySelectorAll('[data-entry-selected="true"]').length === 2`, "two selected cards");
    snap = await note("2-two-selected", { shot: await screenshot("u17a-h1-03-organize-selected.png") });
    must(snap.bar === "2", "the bar counts two");

    // ③ the tag dialog → a new tag on both —
    await click('[data-organize-tag="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="tag"]') !== null`, "the tag dialog");
    await typeInto('[data-organize-new-input="tag"]', TAG_A);
    snap = await note("3-tag-dialog", { shot: await screenshot("u17a-h1-04-tag-dialog.png") });
    must(snap.dialog === "tag" && snap.optionsEmpty, "the tag dialog shows its empty face");
    await submit('[data-organize-new-form="tag"]');
    await waitFor(
      `document.querySelector('[data-organize-dialog="tag"] [data-organize-option="${TAG_A}"]')?.getAttribute('aria-pressed') === "true"`,
      "the tag applied to the whole selection",
    );
    snap = await note("3-tag-applied", { shot: await screenshot("u17a-h1-05-tag-dialog-applied.png") });
    must(
      snap.options.some((option) => option.option === TAG_A && option.state === "all"),
      "the editor's chip reads pressed for the whole selection",
    );
    // The editor stays open for more toggles; close it explicitly.
    await click('[data-organize-dialog="tag"] [data-organize-close="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="tag"]') === null`, "the tag editor closed");
    await sleep(600);
    snap = await note("3-tagged", { shot: await screenshot("u17a-h1-06-tags-on-cards-and-filter-chip.png") });
    must(snap.taggedCards >= 2, "the cards carry their tag badges");
    must(snap.chips.some((chip) => chip.name === TAG_A), "the tag is a filter chip now");

    // leave the mode: the selection drops, the tags stay
    await click('[data-organize-mode="true"]');
    await waitFor(`document.querySelector('[data-organize-bar="true"]') === null`, "the mode off");

    // ④ the tag filter hit —
    await click(`[data-tag-chip="${TAG_A}"]`);
    await waitFor(`document.querySelector('[data-tag-chip="${TAG_A}"]').getAttribute('data-tag-active') === "true"`, "the chip active");
    await sleep(700);
    snap = await note("4-tag-filter-hit", { shot: await screenshot("u17a-h1-07-tag-filter-hit.png") });
    must(snap.cards === 2, `the tag filter narrows the grid to the two tagged works (cards=${snap.cards})`);
    await click(`[data-tag-chip="${TAG_A}"]`);
    await sleep(700);

    // ⑤ the group dialog → a new group → the sidebar → browsing it —
    await click('[data-organize-mode="true"]');
    await click("[data-organize-toggle]", 2);
    await click("[data-organize-toggle]", 3);
    await waitFor(`document.querySelector('[data-organize-bar="true"]')?.getAttribute('data-organize-selected-count') === "2"`, "two selected again");
    await click('[data-organize-group="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="group"]') !== null`, "the group dialog");
    snap = await note("5-group-dialog-empty", { shot: await screenshot("u17a-h1-08-group-dialog-empty.png") });
    must(snap.dialog === "group" && snap.optionsEmpty, "the group dialog shows its empty face");
    await typeInto('[data-organize-new-input="group"]', GROUP);
    await submit('[data-organize-new-form="group"]');
    await waitFor(
      `document.querySelectorAll('[data-organize-group-row]').length === 1 && document.querySelector('[data-organize-dialog="group"] [data-organize-option-state="all"]') !== null`,
      "the group created and the selection added",
    );
    await click('[data-organize-dialog="group"] [data-organize-close="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="group"]') === null`, "the group editor closed");
    await click('[data-organize-mode="true"]');
    await waitFor(`document.querySelector('[data-organize-bar="true"]') === null`, "the mode off");
    await sleep(500);
    snap = await note("5-group-in-sidebar", { shot: await screenshot("u17a-h1-09-group-sidebar.png") });
    must(snap.groups.length === 1 && snap.groups[0].name === GROUP, "the sidebar lists the new group");

    await click('[data-organize-group-row] [data-organize-group]:not([data-organize-group="all"])');
    await sleep(800);
    snap = await note("5-group-browse", { shot: await screenshot("u17a-h1-10-group-browse.png") });
    must(snap.cards === 2, `browsing the group narrows the grid to its two members (cards=${snap.cards})`);

    // ⑥ hostile: a second group onto the existing name —
    await click('[data-organize-create-group="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="create-group"]') !== null`, "the name prompt");
    await typeInto('[data-organize-name-input="true"]', GROUP);
    await submit('[data-organize-name-form="create-group"]');
    await waitFor(`document.querySelector('[data-organize-error="name_taken"]') !== null`, "the name_taken refusal");
    snap = await note("6-hostile-group-name-taken", { shot: await screenshot("u17a-h1-11-hostile-group-name-taken.png") });
    must(snap.error === "name_taken", "the engine refused the duplicate group name");
    await click('[data-organize-name-cancel="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog]') === null`, "the prompt closed");

    // ⑦ the IA-05 delete confirmation —
    await click("[data-organize-delete-group]");
    await waitFor(`document.querySelector('[data-organize-dialog="delete"]') !== null`, "the delete confirmation");
    snap = await note("7-delete-confirm", { shot: await screenshot("u17a-h1-12-delete-group-confirm.png") });
    must(snap.deleteKind === "group" && snap.deleteCount === "2", "the confirmation names the group and its scope");
    must((snap.deleteScope ?? "").includes("保留"), "the confirmation states the works are kept");
    await click('[data-organize-delete-cancel="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog]') === null`, "the confirmation cancelled");
    snap = await note("7-delete-cancelled");
    must((await state()).groups.length === 1, "cancel keeps the group");
    await click("[data-organize-delete-group]");
    await waitFor(`document.querySelector('[data-organize-dialog="delete"]') !== null`, "the delete confirmation again");
    await click('[data-organize-delete-confirm="true"]');
    await waitFor(`document.querySelector('[data-organize-group-row]') === null`, "the group gone");
    await sleep(800);
    snap = await note("7-group-deleted", { shot: await screenshot("u17a-h1-13-group-deleted-entries-kept.png") });
    must(snap.sidebarEmpty, "the group is gone from the sidebar");
    must(snap.taggedCards >= 2, "the works are still there, still tagged");

    // ⑧ hostile: rename a tag onto an existing name —
    await click("[data-card-tag]", 0);
    await waitFor(`document.querySelector('[data-organize-dialog="tag"]') !== null`, "the single-card tag dialog");
    await typeInto('[data-organize-new-input="tag"]', TAG_B);
    await submit('[data-organize-new-form="tag"]');
    await waitFor(
      `document.querySelector('[data-organize-dialog="tag"] [data-organize-option="${TAG_B}"]')?.getAttribute('aria-pressed') === "true"`,
      "the second tag landed",
    );
    await click('[data-organize-dialog="tag"] [data-organize-close="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="tag"]') === null`, "the single-card editor closed");
    await click('[data-tags-manage="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="manage-tags"]') !== null`, "the tag manager");
    await click(`[data-organize-rename-tag="${TAG_B}"]`);
    await waitFor(`document.querySelector('[data-organize-dialog="rename"]') !== null`, "the rename prompt");
    await typeInto('[data-organize-name-input="true"]', TAG_A);
    await submit('[data-organize-name-form="rename"]');
    await waitFor(`document.querySelector('[data-organize-error="name_taken"]') !== null`, "the name_taken refusal");
    snap = await note("8-hostile-rename-taken", { shot: await screenshot("u17a-h1-14-hostile-rename-tag-taken.png") });
    must(snap.error === "name_taken", "the engine refused the duplicate tag name");
    await click('[data-organize-name-cancel="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog]') === null`, "the manager closed");

    // ⑨ hostile: a selection whose entry left the library —
    if (SANDBOX_DB === null) throw new Error("scenario 9 needs LUMICATCH_DATA_DIR (the sandbox database)");
    await click('[data-organize-mode="true"]');
    await waitFor(`document.querySelector('[data-organize-bar="true"]') !== null`, "the organize bar");
    await click("[data-organize-toggle]", 4);
    await waitFor(`document.querySelectorAll('[data-entry-selected="true"]').length === 1`, "one selected card");
    const staleKey = await evalExpr(`(() => {
      const card = document.querySelector('[data-entry-selected="true"]');
      return { platform: card.getAttribute('data-entry-platform'), workId: card.getAttribute('data-entry-work-id') };
    })()`);
    const db = new DatabaseSync(SANDBOX_DB);
    db.exec("PRAGMA busy_timeout = 5000");
    const removed = db
      .prepare("DELETE FROM library_entry WHERE platform = ? AND work_id = ?")
      .run(staleKey.platform, staleKey.workId);
    db.close();
    must(Number(removed.changes) === 1, `the out-of-band removal touched one row (${JSON.stringify(removed)})`);
    await click('[data-organize-tag="true"]');
    await waitFor(`document.querySelector('[data-organize-dialog="tag"]') !== null`, "the tag dialog");
    await typeInto('[data-organize-new-input="tag"]', "失效选择");
    await submit('[data-organize-new-form="tag"]');
    await waitFor(`document.querySelector('[data-organize-error="entry_not_found"]') !== null`, "the entry_not_found refusal");
    snap = await note("9-hostile-stale-entry", {
      shot: await screenshot("u17a-h1-15-hostile-stale-entry-refused.png"),
      removed: staleKey,
    });
    must(snap.error === "entry_not_found", "the engine refused the stale selection");
    record.outcome = "all scenarios passed";
  } catch (error) {
    record.outcome = `FAILED: ${error.message}`;
    await screenshot("u17a-h1-FAILED-state.png").catch(() => undefined);
    process.exitCode = 1;
  } finally {
    writeFileSync(RECORD_PATH, JSON.stringify(record, null, 2) + "\n");
    console.log(`record: ${RECORD_PATH} — ${record.outcome}`);
    ws.close();
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});

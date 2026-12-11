/**
 * cdp-u17b-h1 — T U.17b's U17B-H1 L4 live drive (FR-LB-12 库内预览, J8 step 2b).
 *
 * Walks the real UI against a `pnpm tauri dev` lane seeded with
 * LUMICATCH_DEV_FIXTURES=1 + LUMICATCH_DEV_LIBRARY_SEED=1000 and
 * LUMICATCH_DATA_DIR redirected to a FRESH sandbox (the seed writes a real
 * playable clip on every video entry and five distinct pages on every
 * gallery entry — `src-tauri/src/app/fixture.rs`):
 *
 *   ⓪ the thousand-entry library under the panel (FR-LB-12-N1): the panel's
 *      time to show and to settle, on entries at the top, the middle and
 *      the bottom of the registration order (recorded, not judged here —
 *      the evidence note reads the numbers),
 *   ① FR-LB-12-A1: a video entry — the element loads the local file through
 *      the library media scheme, decodes it at its size, plays, and the
 *      playhead moves through the native seek control (a real pointer
 *      drag) and through a programmatic seek,
 *   ② FR-LB-12-A2: a five-picture gallery — every page in order, each a
 *      different picture, the last page stopping the pager,
 *   ③ FR-LB-12-A3: a video whose file was deleted outside the app — the
 *      missing state, its reconcile entry opening the reconcile dialog,
 *      and the re-check once the file is back,
 *   ④ hostile: a video file that no decoder can play (the seed's
 *      unplayable lane) — the readable error, the location still shown,
 *   ⑤ hostile: an entry whose record left the library behind the UI (its
 *      row is removed from the sandbox database out-of-band) — the
 *      not-found state; closing refreshes the grid.
 *
 * What this drive can and cannot show, stated for the evidence table: it
 * observes the real media element (ready state, dimensions, the playhead,
 * frames in the screenshots) through the real scheme handler, so playback
 * and seeking are verified live for the clip the seed carries (an H.264
 * MP4); no other codec is exercised.
 *
 * Usage: LUMICATCH_DATA_DIR=<sandbox> node scripts/cdp-u17b-h1.mjs
 * (the WebView2 CDP endpoint on 9559; the sandbox dir names the library
 * for scenarios ③ and ⑤).
 */
import { copyFileSync, mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";

const CDP_HTTP = "http://localhost:9559/json";
const EVIDENCE_DIR = "D:/Onebox/AI-Builder/lumicatch-project/phases/evidence/ux-r3";
const RECORD_PATH = `${EVIDENCE_DIR}/u17b-h1-record.json`;
const SANDBOX_DIR = process.env.LUMICATCH_DATA_DIR ?? null;
const SANDBOX_DB = SANDBOX_DIR ? `${SANDBOX_DIR.replace(/\\/g, "/")}/lumicatch.db` : null;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Finds one file by name under the sandbox library (the seed's tree). */
function findLibraryFile(name) {
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        const found = walk(full);
        if (found) return found;
      } else if (entry.name === name) {
        return full;
      }
    }
    return null;
  };
  return walk(join(SANDBOX_DIR, "collections"));
}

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
  if (SANDBOX_DIR === null || SANDBOX_DB === null) {
    throw new Error("this drive needs LUMICATCH_DATA_DIR (the sandbox directory)");
  }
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
    if (value === undefined)
      throw new Error(`eval returned nothing: ${JSON.stringify(reply.result)}`);
    return value;
  };

  /** Captures the viewport once the sheet's open animation (about
   * 200 ms) has settled — a capture inside it shows the sheet mid-slide. */
  const screenshot = async (name) => {
    await sleep(450);
    const reply = await send("Page.captureScreenshot", { format: "png" });
    const path = `${EVIDENCE_DIR}/${name}`;
    writeFileSync(path, Buffer.from(reply.result.data, "base64"));
    console.log(`shot: ${name}`);
    return name;
  };

  /** Polls a probe until it answers truthy (the settled signals). An
   * evaluation that fails outright (a page mid-reload) counts as "not
   * yet" rather than ending the drive. */
  const waitFor = async (probe, label, attempts = 60) => {
    for (let attempt = 0; attempt < attempts; attempt += 1) {
      let value = false;
      try {
        value = await evalExpr(probe);
      } catch {
        // not yet
      }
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
      return { ok: true };
    })()`);

  /** Closes the panel through its own footer's close button. */
  const closePanel = async () => {
    const closed = await evalExpr(`(() => {
      const buttons = Array.from(document.querySelectorAll('[data-slot="dialog-footer"] button'));
      const close = buttons.find(
        (button) =>
          !button.hasAttribute("data-detail-verify") &&
          !button.hasAttribute("data-detail-recheck") &&
          (button.textContent ?? "").trim().length > 0,
      );
      if (!close) return false;
      close.click();
      return true;
    })()`);
    if (!closed) throw new Error("the panel's close button was not found");
    await waitFor(`document.querySelector('[data-detail-panel]') === null`, "the panel closed");
  };

  // — the page's own machine mirror —
  const PANEL = `(() => {
    const root = document.querySelector('[data-detail-panel]');
    const video = document.querySelector('[data-detail-video]');
    const image = document.querySelector('[data-detail-page-image]');
    const text = (selector) => document.querySelector(selector)?.textContent ?? null;
    return {
      open: root !== null,
      kind: root?.getAttribute('data-detail-panel') ?? null,
      status: root?.getAttribute('data-detail-status') ?? null,
      readyMs: root?.getAttribute('data-detail-ready-ms') ?? null,
      title: text('[data-detail-title]'),
      page: document.querySelector('[data-detail-gallery]')?.getAttribute('data-detail-page') ?? null,
      pagePrevDisabled: document.querySelector('[data-detail-page-prev]')?.disabled ?? null,
      pageNextDisabled: document.querySelector('[data-detail-page-next]')?.disabled ?? null,
      missing: document.querySelector('[data-detail-missing]')?.getAttribute('data-detail-missing-count') ?? null,
      partial: document.querySelector('[data-detail-partial-count]')?.getAttribute('data-detail-partial-count') ?? null,
      videoError: document.querySelector('[data-detail-video-error]') !== null,
      videoErrorText: text('[data-detail-video-error]'),
      missingText: text('[data-detail-missing]'),
      notFoundText: text('[data-detail-notice]'),
      verifyEntry: document.querySelector('[data-detail-verify="true"]') !== null,
      recheck: document.querySelector('[data-detail-recheck="true"]') !== null,
      location: document.querySelector('[data-detail-location]')?.getAttribute('data-detail-location') ?? null,
      locationText: text('[data-detail-location]'),
      meta: text('[data-detail-meta]'),
      files: Array.from(document.querySelectorAll('[data-detail-file]')).map((row) => [
        row.getAttribute('data-detail-file').split('/').pop(),
        row.getAttribute('data-file-state'),
      ]),
      video:
        video && video.tagName === 'VIDEO'
          ? {
              readyState: video.readyState,
              networkState: video.networkState,
              currentTime: video.currentTime,
              duration: Number.isFinite(video.duration) ? video.duration : null,
              paused: video.paused,
              width: video.videoWidth,
              height: video.videoHeight,
              error: video.error ? video.error.code : null,
              src: video.currentSrc,
            }
          : null,
      image: image ? { width: image.naturalWidth, height: image.naturalHeight } : null,
      count: text('[data-browse-count]'),
      cards: document.querySelectorAll('[data-entry-work-id]').length,
      verifyDialog: document.querySelector('[data-verify-dialog]') !== null,
      verifyMissing: document.querySelector('[data-verify-missing]') !== null,
    };
  })()`;

  /** Samples one pixel of the page on screen (the seeded pages differ by color). */
  const pagePixel = () =>
    evalExpr(`(() => {
      const image = document.querySelector('[data-detail-page-image]');
      if (!image || !image.naturalWidth) return null;
      const canvas = document.createElement('canvas');
      canvas.width = 1;
      canvas.height = 1;
      const context = canvas.getContext('2d');
      context.drawImage(image, 8, 8, 1, 1, 0, 0, 1, 1);
      return Array.from(context.getImageData(0, 0, 1, 1).data);
    })()`);

  /**
   * Opens one entry's card and measures, in the page, how long the panel
   * takes to show and to be ready — a MutationObserver armed before the
   * click, so no polling granularity is in the numbers.
   */
  const openEntry = async (workId) => {
    // Arm the timers and the observer in the page, then open the card
    // with a real pointer click — the interaction a user makes, so
    // focus-visible and the open animation behave as they would for one.
    const point = await evalExpr(`(async () => {
      const opener = document.querySelector('[data-detail-open="${workId}"]');
      if (!opener) return null;
      const seen = { panel: null, ready: null, clicked: null };
      window.__u17bOpen = seen;
      const note = () => {
        if (seen.panel === null && document.querySelector('[data-detail-panel]') !== null) seen.panel = performance.now();
        if (seen.ready === null && document.querySelector('[data-detail-status="ready"]') !== null) seen.ready = performance.now();
      };
      const observer = new MutationObserver(note);
      observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-detail-status'] });
      window.__u17bObserver = observer;
      // The clock starts on the page's own mousedown, not on the caller's
      // side of the CDP round trips.
      document.addEventListener(
        "mousedown",
        () => {
          if (seen.clicked === null) seen.clicked = performance.now();
        },
        { capture: true },
      );
      opener.scrollIntoView({ block: "center" });
      await new Promise((resolve) => setTimeout(resolve, 120));
      const { left, width } = opener.getBoundingClientRect();
      const top = Math.max(0, opener.getBoundingClientRect().top);
      const bottom = Math.min(window.innerHeight, opener.getBoundingClientRect().bottom);
      return { x: left + width / 2, y: (top + bottom) / 2 };
        })()`);
    if (point === null) return { error: "card not mounted: ${workId}" };
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y });
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: point.x,
      y: point.y,
      button: "left",
      clickCount: 1,
    });
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: point.x,
      y: point.y,
      button: "left",
      clickCount: 1,
    });
    return evalExpr(`(async () => {
      const seen = window.__u17bOpen;
      const settled = () => {
        const status = document.querySelector('[data-detail-panel]')?.getAttribute('data-detail-status');
        return status !== undefined && status !== null && status !== 'checking';
      };
      const deadline = seen.clicked + 10000;
      while (!settled() && performance.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      window.__u17bObserver.disconnect();
      if (seen.panel === null && document.querySelector('[data-detail-panel]') !== null) seen.panel = performance.now();
      if (seen.ready === null && document.querySelector('[data-detail-status="ready"]') !== null) seen.ready = performance.now();
      return {
        toShowMs: seen.panel === null ? null : Math.round(seen.panel - seen.clicked),
        toReadyMs: seen.ready === null ? null : Math.round(seen.ready - seen.clicked),
      };
    })()`);
  };

  /** Narrows the grid to one entry through the browse search (a seeded
   * entry's title ends in its one-based number, so the search isolates it). */
  const narrowTo = async (workId) => {
    const number = Number(workId.split("-")[1]) + 1;
    await typeInto("[data-browse-search]", `第${number}期`);
    await waitFor(
      `document.querySelectorAll('[data-entry-work-id]').length === 1 && document.querySelector('[data-detail-open="${workId}"]') !== null`,
      `the grid narrowed to ${workId}`,
    );
  };
  const clearSearch = async () => {
    await typeInto("[data-browse-search]", "");
    await waitFor(
      `/\\d{4}/.test(document.querySelector('[data-browse-count]')?.textContent ?? '')`,
      "the full grid back",
    );
  };

  const record = { scenarios: [], timings: [] };
  const note = async (name, extra = {}) => {
    const snapshot = await evalExpr(PANEL);
    record.scenarios.push({ name, ...extra, state: snapshot });
    console.log(name, JSON.stringify(snapshot));
    return snapshot;
  };
  const must = (condition, message) => {
    if (!condition) throw new Error(`ASSERTION FAILED: ${message}`);
  };

  /** One pointer drag across the video element's bottom strip. */
  const dragAtInset = async (inset, fromRatio, toRatio) => {
    const rect = await evalExpr(`(() => {
      const video = document.querySelector('[data-detail-video]');
      if (!video) return null;
      const { left, top, width, height } = video.getBoundingClientRect();
      return { left, top, width, height };
    })()`);
    if (!rect) throw new Error("no video element to drag on");
    const y = rect.top + rect.height - inset;
    const xAt = (ratio) => rect.left + rect.width * ratio;
    const before = await evalExpr(`document.querySelector('[data-detail-video]').currentTime`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: xAt(fromRatio), y });
    await sleep(500);
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: xAt(fromRatio),
      y,
      button: "left",
      clickCount: 1,
    });
    for (let step = 1; step <= 8; step += 1) {
      const ratio = fromRatio + ((toRatio - fromRatio) * step) / 8;
      await send("Input.dispatchMouseEvent", {
        type: "mouseMoved",
        x: xAt(ratio),
        y,
        button: "left",
        buttons: 1,
      });
      await sleep(40);
    }
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: xAt(toRatio),
      y,
      button: "left",
      clickCount: 1,
    });
    await sleep(500);
    const after = await evalExpr(
      `(() => { const video = document.querySelector('[data-detail-video]'); return video ? video.currentTime : ${before}; })()`,
    );
    return Math.abs(after - before) > 0.2;
  };

  /**
   * A real pointer drag over the video's native seek control. The
   * control's strip is somewhere along the bottom edge of the element;
   * the drive tries a few heights and reports the one that moved the
   * playhead (null when none did).
   */
  const dragSeekControl = async (fromRatio, toRatio) => {
    for (const inset of [12, 20, 28, 36]) {
      if (await dragAtInset(inset, fromRatio, toRatio)) return inset;
    }
    return null;
  };

  /** The id of the first card on screen whose entry is a video / a gallery. */
  const firstCardOfKind = async (parity) =>
    evalExpr(`(() => {
      const ids = Array.from(document.querySelectorAll('[data-detail-open]')).map((button) =>
        button.getAttribute('data-detail-open'),
      );
      return ids.find((id) => Number(id.split('-')[1]) % 2 === ${parity}) ?? null;
    })()`);

  try {
    // A clean page: the drive starts from the seeded grid's first load,
    // whatever an earlier run left open.
    await send("Page.reload");
    await sleep(1500);
    // — the seeded library settles —
    await waitFor(
      `document.querySelectorAll('[data-entry-work-id]').length > 0 && /1000/.test(document.querySelector('[data-browse-count]')?.textContent ?? '')`,
      "the thousand-entry grid",
    );
    await sleep(800);

    await screenshot("u17b-h1-10a-thousand-library-grid.png");

    // ⓪ FR-LB-12-N1: the panel's time to show / to settle at three
    // positions of the registration order — seven opens each, so the
    // median and the worst sample both reach the record — and the detail
    // command itself timed straight through the bridge, which tells the
    // command's cost apart from the renderer's.
    const SAMPLES = 7;
    for (const [position, workId] of [
      ["newest", "seed-999"],
      ["middle", "seed-500"],
      ["oldest", "seed-0"],
    ]) {
      if (position !== "newest") await narrowTo(workId);
      const opens = [];
      for (let sample = 0; sample < SAMPLES; sample += 1) {
        const timing = await openEntry(workId);
        must(timing.error === undefined, `${position}: ${JSON.stringify(timing)}`);
        opens.push(timing);
        if (sample === 0 && position === "newest") {
          // The thousand-entry library under the open panel.
          await screenshot("u17b-h1-10-thousand-library-panel.png");
          record.scenarios.push({ name: "0-thousand-library", state: await evalExpr(PANEL) });
        }
        await closePanel();
      }
      const commandMs = await evalExpr(`(async () => {
        const card = document.querySelector('[data-entry-work-id="${workId}"]');
        const platform = card.getAttribute('data-entry-platform');
        const invoke = window.__TAURI_INTERNALS__.invoke;
        const out = [];
        for (let index = 0; index < ${SAMPLES}; index += 1) {
          const started = performance.now();
          await invoke('library_entry_detail', { platform, workId: '${workId}' });
          out.push(Math.round((performance.now() - started) * 10) / 10);
        }
        return out;
      })()`);
      record.timings.push({ position, workId, opens, commandMs });
      console.log(`timing ${position} (${workId})`, JSON.stringify({ opens, commandMs }));
      if (position !== "newest") await clearSearch();
    }
    let snap = await evalExpr(PANEL);
    must(/1000/.test(snap.count ?? ""), `the library holds a thousand entries (${snap.count})`);
    must(
      record.timings.every((row) =>
        row.opens.every((open) => open.toShowMs !== null && open.toReadyMs !== null),
      ),
      `every panel showed and settled: ${JSON.stringify(record.timings)}`,
    );

    // ① FR-LB-12-A1: the video plays, and the playhead moves.
    const videoId = await firstCardOfKind(0);
    must(videoId !== null, "a video entry is on the first screen");
    const videoTiming = await openEntry(videoId);
    await waitFor(
      `(() => { const video = document.querySelector('[data-detail-video]'); return video !== null && video.readyState >= 2 && video.videoWidth > 0; })()`,
      "the video has a frame",
    );
    await evalExpr(
      `(() => { const video = document.querySelector('[data-detail-video]'); video.muted = true; return video.play().then(() => true); })()`,
    );
    await sleep(1200);
    snap = await note("1-video-playing", {
      shot: await screenshot("u17b-h1-01-video-playing.png"),
      timing: videoTiming,
    });
    must(
      snap.video !== null && snap.video.width === 320 && snap.video.height === 180,
      `the local file decodes at its size: ${JSON.stringify(snap.video)}`,
    );
    must(
      snap.video.paused === false && snap.video.currentTime > 0.5,
      `the video is playing: ${JSON.stringify(snap.video)}`,
    );
    must(
      (snap.video.src ?? "").includes("library-media"),
      `the element loads through the library media scheme: ${snap.video.src}`,
    );
    must(
      snap.files.length === 2 && snap.files.every(([, state]) => state === "present"),
      `both files read as present: ${JSON.stringify(snap.files)}`,
    );
    await evalExpr(
      `(() => { document.querySelector('[data-detail-video]').pause(); return true; })()`,
    );

    // The playhead through the native seek control: a real pointer drag
    // from 20% to 80% of the timeline.
    const seekInset = await dragSeekControl(0.2, 0.8);
    await sleep(600);
    snap = await note("1-video-seek-control", {
      shot: await screenshot("u17b-h1-02-video-seek-control.png"),
      seekInset,
    });
    must(
      seekInset !== null && snap.video.currentTime > snap.video.duration * 0.6,
      `the drag on the native seek control moved the playhead to the far end: ${JSON.stringify({ seekInset, video: snap.video })}`,
    );
    await evalExpr(
      `(() => { const video = document.querySelector('[data-detail-video]'); return new Promise((resolve) => { video.addEventListener('seeked', () => resolve(true), { once: true }); video.currentTime = 0.5; }); })()`,
    );
    await sleep(400);
    snap = await note("1-video-seek-start", {
      shot: await screenshot("u17b-h1-03-video-seek-start.png"),
    });
    must(
      Math.abs(snap.video.currentTime - 0.5) < 0.1,
      `the playhead went back near the start: ${JSON.stringify(snap.video)}`,
    );
    await closePanel();

    // ② FR-LB-12-A2: the gallery, every page in order.
    const galleryId = await firstCardOfKind(1);
    must(galleryId !== null, "a gallery entry is on the first screen");
    await openEntry(galleryId);
    await waitFor(
      `document.querySelector('[data-detail-page-image]') !== null`,
      "the first page's picture",
    );
    const pixels = [];
    const pages = [];
    for (let page = 1; page <= 5; page += 1) {
      await waitFor(
        `document.querySelector('[data-detail-gallery]')?.getAttribute('data-detail-page') === "${page}/5" && document.querySelector('[data-detail-page-image]') !== null`,
        `page ${page}`,
      );
      snap = await note(`2-gallery-page-${page}`);
      pages.push(snap.page);
      pixels.push(await pagePixel());
      await screenshot(`u17b-h1-04-gallery-page-${page}.png`);
      if (page < 5) await click('[data-detail-page-next="true"]');
    }
    snap = await note("2-gallery-last-page");
    must(
      snap.pageNextDisabled === true && snap.pagePrevDisabled === false,
      "the pager stops at the last page",
    );
    must(
      new Set(pixels.map((pixel) => JSON.stringify(pixel))).size === 5,
      `the five pages are five different pictures: ${JSON.stringify(pixels)}`,
    );
    must(pages.join(",") === "1/5,2/5,3/5,4/5,5/5", `every page in order: ${pages.join(",")}`);
    must(
      snap.files.length === 5,
      `the file list carries the five pages: ${JSON.stringify(snap.files)}`,
    );
    await closePanel();

    // ②b The list view: a row opens the same panel.
    await click('[data-browse-view="list"]');
    await waitFor(
      `document.querySelector('[data-browse-view="list"]')?.getAttribute('aria-pressed') === 'true' && document.querySelector('[data-detail-open]') !== null`,
      "the list view",
    );
    await sleep(600);
    const rowId = await evalExpr(
      `document.querySelector('[data-detail-open]').getAttribute('data-detail-open')`,
    );
    await openEntry(rowId);
    snap = await note("2b-list-view-panel", {
      shot: await screenshot("u17b-h1-11-list-view-panel.png"),
    });
    must(
      snap.open && (snap.kind === "video" || snap.kind === "gallery"),
      `a row opens the panel: ${JSON.stringify(snap.kind)}`,
    );
    await closePanel();
    await click('[data-browse-view="grid"]');
    await waitFor(
      `document.querySelector('[data-browse-view="grid"]')?.getAttribute('aria-pressed') === 'true'`,
      "the grid view back",
    );
    await sleep(600);

    // ③ FR-LB-12-A3: a file deleted outside the app.
    const missingId = "seed-996";
    const missingPath = findLibraryFile(`${missingId}.mp4`);
    must(missingPath !== null, `the sandbox holds ${missingId}.mp4`);
    const backup = join(tmpdir(), "u17b-h1-seed-996.mp4.backup");
    copyFileSync(missingPath, backup);
    rmSync(missingPath);
    await openEntry(missingId);
    snap = await note("3-missing-file", { shot: await screenshot("u17b-h1-05-missing-state.png") });
    must(
      snap.kind === "missing" && snap.missing === "1",
      `the missing state names one missing file: ${JSON.stringify(snap)}`,
    );
    must(snap.verifyEntry === true, "the missing state carries the reconcile entry");
    must(
      snap.video === null && snap.videoError === false,
      "no broken media element is left on screen",
    );
    must(snap.location !== null && snap.location !== "", "the location stays on screen");
    // The reconcile entry opens the existing reconcile dialog.
    await click('[data-detail-verify="true"]');
    await waitFor(
      `document.querySelector('[data-verify-dialog]') !== null && document.querySelector('[data-verify-missing]') !== null`,
      "the reconcile report",
    );
    snap = await note("3-missing-reconcile-dialog", {
      shot: await screenshot("u17b-h1-06-missing-reconcile-dialog.png"),
    });
    must(
      snap.verifyDialog === true && snap.verifyMissing === true,
      "the reconcile dialog lists the missing work",
    );
    await click('[data-verify-dialog] [data-slot="dialog-close"]');
    await waitFor(
      `document.querySelector('[data-verify-dialog]') === null`,
      "the reconcile dialog closed",
    );
    // The file comes back; the re-check clears the missing state.
    copyFileSync(backup, missingPath);
    rmSync(backup);
    await click('[data-detail-recheck="true"]');
    await waitFor(
      `document.querySelector('[data-detail-panel]')?.getAttribute('data-detail-panel') === 'video'`,
      "the preview is back after the re-check",
    );
    snap = await note("3-missing-rechecked", {
      shot: await screenshot("u17b-h1-07-missing-rechecked.png"),
    });
    must(snap.verifyEntry === false, "an intact entry offers no reconcile entry");
    await closePanel();

    // ④ hostile: a video file no decoder can play.
    await narrowTo("seed-50");
    await openEntry("seed-50");
    await waitFor(
      `document.querySelector('[data-detail-video-error]') !== null`,
      "the unplayable-video error",
    );
    snap = await note("4-hostile-unplayable-video", {
      shot: await screenshot("u17b-h1-08-hostile-video-unplayable.png"),
    });
    must(snap.videoError === true, "the unplayable video shows its readable error");
    must(snap.video === null, "no broken media element is left on screen");
    must(snap.location !== null && snap.location !== "", "the location is still shown");
    await closePanel();
    await clearSearch();

    // ⑤ hostile: the entry left the library behind the UI.
    const staleKey = await evalExpr(`(() => {
      const card = document.querySelector('[data-entry-work-id="seed-995"]');
      return card
        ? { platform: card.getAttribute('data-entry-platform'), workId: card.getAttribute('data-entry-work-id') }
        : null;
    })()`);
    must(staleKey !== null, "seed-995's card is on the first screen");
    const db = new DatabaseSync(SANDBOX_DB);
    db.exec("PRAGMA busy_timeout = 5000");
    const removed = db
      .prepare("DELETE FROM library_entry WHERE platform = ? AND work_id = ?")
      .run(staleKey.platform, staleKey.workId);
    db.close();
    must(
      Number(removed.changes) === 1,
      `the out-of-band removal touched one row (${JSON.stringify({ staleKey, removed })})`,
    );
    await openEntry("seed-995");
    snap = await note("5-hostile-entry-not-found", {
      shot: await screenshot("u17b-h1-09-hostile-entry-not-found.png"),
    });
    must(
      snap.status === "not-found" && snap.kind === "not-found",
      `the not-found state: ${JSON.stringify(snap)}`,
    );
    must(snap.video === null, "no media element for an entry that is gone");
    await closePanel();
    await waitFor(
      `/999/.test(document.querySelector('[data-browse-count]')?.textContent ?? '')`,
      "the grid refreshed after the close",
    );
    snap = await note("5-grid-refreshed");
    must(
      /999/.test(snap.count ?? ""),
      `the card that left the library is gone from the count: ${snap.count}`,
    );
    record.outcome = "all scenarios passed";
  } catch (error) {
    record.outcome = `FAILED: ${error.message}`;
    await screenshot("u17b-h1-FAILED-state.png").catch(() => undefined);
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

import { createElement, type ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";

// The cleanup surfaces' component scenarios (T 4.8 / FR-LB-09): the
// IA-05 confirmation (the organize bar's removal, the verify report's
// remove-missing and orphan deletion) and the verify report's two new
// disposal entries — rendered with the repo's SSR smoke pattern
// (renderToString — no jsdom in this environment) against the real
// zh-CN resources. Every face has its normal state and a hostile one
// (a failed response rendering inline, a report payload without its
// lists). The DOM assertions are string-level (the surfaces' own data-*
// hooks and the rendered copy); every CJK expectation references the
// locale resource, so the i18n gate stays clean.
//
// Radix's Dialog renders through a DOM portal that produces nothing
// under SSR, so the UI dialog layer is mocked into in-place wrappers —
// the library-organize-ui suite's precedent.

vi.mock("@/components/ui/dialog", () => {
  const passthrough = (slot: string) => {
    const wrapper = ({ children }: { children?: ReactNode }) =>
      createElement("div", { "data-mock-slot": slot }, children);
    return wrapper;
  };
  return {
    Dialog: ({ children, open }: { children?: ReactNode; open?: boolean }) =>
      open ? createElement("div", { "data-mock-slot": "dialog" }, children) : null,
    DialogTrigger: passthrough("trigger"),
    DialogClose: passthrough("close"),
    DialogPortal: passthrough("portal"),
    DialogOverlay: passthrough("overlay"),
    DialogContent: ({
      children,
      closeLabel,
      ...rest
    }: {
      children?: ReactNode;
      closeLabel?: string;
      [key: string]: unknown;
    }) => {
      // The close label is the adapter's concern; the mock drops it.
      void closeLabel;
      return createElement("div", { "data-mock-slot": "content", ...rest }, children);
    },
    DialogHeader: passthrough("header"),
    DialogFooter: passthrough("footer"),
    DialogTitle: passthrough("title"),
    DialogDescription: passthrough("description"),
  };
});

import { LibraryCleanupDialog } from "@/components/library-cleanup-dialog";
import { LibraryOrganizeBar } from "@/components/library-organize-bar";
import { VerifyDialog } from "@/components/verify-dialog";
import { normalizeVerifyReport, type VerifyReport } from "@/lib/recovery";
import { initialVerifyState, type VerifyState } from "@/lib/recovery-state";
import {
  cleanupReducer,
  initialCleanupState,
  type CleanupTarget,
  type LibraryCleanupEvent,
  type LibraryCleanupState,
} from "@/lib/library-cleanup-state";

const COPY = zhCN.library.cleanup;
const VERIFY_COPY = zhCN.library.verify;
const NOOP = () => undefined;

/** The confirmation state for one target (optionally refined). */
function stateWith(
  dialog: CleanupTarget,
  overrides: Partial<LibraryCleanupState> = {},
): LibraryCleanupState {
  return { ...initialCleanupState(), dialog, ...overrides };
}

/** The state after a sequence of events from a given start. */
function after(state: LibraryCleanupState, ...events: LibraryCleanupEvent[]): LibraryCleanupState {
  return events.reduce(cleanupReducer, state);
}

/** The single opening `<button …>` tag that carries the hook. */
function buttonTag(html: string, hook: string): string {
  const tag = (html.match(/<button[^>]*>/g) ?? []).find((candidate) => candidate.includes(hook));
  if (tag === undefined) throw new Error(`no button carries ${hook}`);
  return tag;
}

/** Whether a button tag carries the disabled attribute. */
function isDisabled(tag: string): boolean {
  return tag.includes('disabled=""');
}

function renderCleanup(state: LibraryCleanupState): string {
  return renderToString(
    createElement(LibraryCleanupDialog, {
      state,
      onToggleDeleteFiles: NOOP,
      onConfirm: NOOP,
      onClose: NOOP,
    }),
  );
}

/** A fixture verify report with one missing entry and two orphan groups. */
function report(): VerifyReport {
  return normalizeVerifyReport({
    entries_checked: 5,
    files_checked: 8,
    missing: [{ platform: "douyin", work_id: "w1", author_name: "Author", files: ["a.mp4"] }],
    size_mismatches: [],
    orphans: [
      {
        directory: "douyin/a/post/w9",
        files: ["douyin/a/post/w9/v.mp4", "douyin/a/post/w9/c.jpg"],
      },
      { directory: "douyin/b/like/w7", files: ["douyin/b/like/w7/v.mp4"] },
    ],
  });
}

function renderVerify(
  partial: Partial<VerifyState>,
  overrides: Partial<Parameters<typeof VerifyDialog>[0]> = {},
) {
  const state: VerifyState = { ...initialVerifyState(), ...partial };
  const onRemoveMissing = vi.fn();
  const onDeleteOrphan = vi.fn();
  const html = renderToString(
    createElement(VerifyDialog, {
      state,
      onVerify: NOOP,
      onRedownload: NOOP,
      onRegisterOrphan: NOOP,
      onRegisterAll: NOOP,
      onRemoveMissing,
      onDeleteOrphan,
      onClose: NOOP,
      ...overrides,
    }),
  );
  return { html, onRemoveMissing, onDeleteOrphan };
}

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

describe("the cleanup confirmation for a selection (IA-05, FR-LB-09)", () => {
  const selection: CleanupTarget = {
    type: "entries",
    keys: [
      { platform: "douyin", work_id: "w1" },
      { platform: "douyin", work_id: "w2" },
    ],
    source: "selection",
    deleteFiles: false,
  };

  it("normal state: names the scope (how many works), states the files are kept, and opens with the switch off", () => {
    const html = renderCleanup(stateWith(selection));
    expect(html).toContain(COPY.dialog.title);
    expect(html).toContain(COPY.dialog.description_keep.replace("{{count}}", "2"));
    expect(html).not.toContain(COPY.dialog.description_delete);
    expect(html).toContain('data-cleanup-dialog="entries"');
    expect(html).toContain('data-cleanup-count="2"');
    expect(html).toContain('data-cleanup-delete-files="false"');
    // The switch is present, unchecked, and labelled.
    expect(html).toContain('data-cleanup-delete-files-switch="true"');
    expect(html).toContain('data-state="unchecked"');
    expect(html).toContain(COPY.dialog.delete_files);
    expect(html).toContain(COPY.dialog.delete_files_hint);
  });

  it("turning the switch on switches the scope copy to the unrecoverable one", () => {
    const html = renderCleanup(stateWith({ ...selection, deleteFiles: true } as CleanupTarget));
    expect(html).toContain(COPY.dialog.description_delete.replace("{{count}}", "2"));
    expect(html).not.toContain(COPY.dialog.description_keep);
    expect(html).toContain('data-cleanup-delete-files="true"');
    expect(html).toContain('data-state="checked"');
  });

  it("cancel is focused and the confirm is the destructive button", () => {
    const html = renderCleanup(stateWith(selection));
    expect(buttonTag(html, 'data-cleanup-cancel="true"')).toContain("autofocus");
    const confirm = buttonTag(html, 'data-cleanup-confirm="true"');
    expect(html).toContain(COPY.dialog.confirm);
    expect(confirm).toContain("bg-destructive");
    expect(isDisabled(confirm)).toBe(false);
    expect(html).not.toContain('role="alert"');
  });

  it("busy state: both controls wait and the spinner shows", () => {
    const html = renderCleanup(stateWith(selection, { busy: true }));
    expect(isDisabled(buttonTag(html, 'data-cleanup-confirm="true"'))).toBe(true);
    expect(isDisabled(buttonTag(html, 'data-cleanup-cancel="true"'))).toBe(true);
    expect(html).toContain("animate-spin");
  });

  it("hostile state: a failed response (a locked file) renders its specific reason inline and the dialog stays open", () => {
    const refused = after(
      stateWith(selection),
      { type: "confirm-started" },
      { type: "confirm-failed", code: "file_locked" },
    );
    const html = renderCleanup(refused);
    expect(html).toContain('role="alert"');
    expect(html).toContain('data-cleanup-error="file_locked"');
    expect(html).toContain(COPY.errors.file_locked);
    expect(html).toContain('data-cleanup-dialog="entries"');
    // Nothing is left waiting: the user can read the reason and retry.
    expect(isDisabled(buttonTag(html, 'data-cleanup-confirm="true"'))).toBe(false);
  });

  it("hostile state: a stale selection's refusal names its own reason; an unknown code falls back to the generic copy", () => {
    const stale = stateWith(selection, { errorCode: "entry_not_found" });
    expect(renderCleanup(stale)).toContain(COPY.errors.entry_not_found);
    const unknown = stateWith(selection, { errorCode: "not-a-code-the-ui-knows" });
    expect(renderCleanup(unknown)).toContain(COPY.errors.failed);
  });

  it("renders nothing when no confirmation is open", () => {
    expect(renderCleanup(initialCleanupState())).toBe("");
  });
});

describe("the cleanup confirmation for the verify report's missing records", () => {
  it("carries its own title and scope copy, and the files switch as well", () => {
    const target: CleanupTarget = {
      type: "entries",
      keys: [{ platform: "douyin", work_id: "w1" }],
      source: "missing",
      deleteFiles: false,
    };
    const html = renderCleanup(stateWith(target));
    expect(html).toContain(COPY.dialog.missing_title);
    expect(html).toContain(COPY.dialog.missing_description_keep.replace("{{count}}", "1"));
    expect(html).toContain('data-cleanup-source="missing"');
    const deleted = renderCleanup(stateWith({ ...target, deleteFiles: true } as CleanupTarget));
    expect(deleted).toContain(COPY.dialog.missing_description_delete.replace("{{count}}", "1"));
  });
});

describe("the cleanup confirmation for an orphan deletion", () => {
  it("names the folder and the file count, states it cannot be undone, and carries no files switch", () => {
    const html = renderCleanup(
      stateWith({ type: "orphan", directory: "douyin/a/post/w9", fileCount: 2 }),
    );
    expect(html).toContain(COPY.dialog.orphan_title);
    expect(html).toContain(
      COPY.dialog.orphan_description
        .replace("{{directory}}", "douyin/a/post/w9")
        .replace("{{count}}", "2"),
    );
    expect(html).toContain('data-cleanup-dialog="orphan"');
    expect(html).toContain(COPY.dialog.orphan_confirm);
    expect(html).toContain('data-cleanup-confirm="true"');
    expect(html).not.toContain("data-cleanup-delete-files-switch");
  });

  it("hostile state: an unusable folder's refusal renders inline", () => {
    const html = renderCleanup(
      stateWith(
        { type: "orphan", directory: "gone", fileCount: 1 },
        { errorCode: "orphan_invalid" },
      ),
    );
    expect(html).toContain('data-cleanup-error="orphan_invalid"');
    expect(html).toContain(COPY.errors.orphan_invalid);
  });
});

describe("the organize bar's removal entry (J8 step 3)", () => {
  function renderBar(selectedCount: number): string {
    return renderToString(
      createElement(LibraryOrganizeBar, {
        selectedCount,
        matchCount: 40,
        busy: false,
        onSelectAll: NOOP,
        onClear: NOOP,
        onTag: NOOP,
        onGroup: NOOP,
        onRemove: NOOP,
      }),
    );
  }

  it("empty state: nothing selected — the entry waits", () => {
    expect(isDisabled(buttonTag(renderBar(0), 'data-organize-remove="true"'))).toBe(true);
  });

  it("normal state: the entry is enabled, labelled, and a quiet one (no danger fill)", () => {
    const html = renderBar(2);
    const remove = buttonTag(html, 'data-organize-remove="true"');
    expect(isDisabled(remove)).toBe(false);
    expect(html).toContain(zhCN.library.organize.bar_remove);
    expect(remove).toContain("text-muted-foreground");
    expect(remove).not.toContain("bg-destructive");
  });
});

describe("the verify report's cleanup entries (FR-LB-08's disposals, T 4.8)", () => {
  function reportState(): VerifyState {
    return { ...initialVerifyState(), phase: "report", report: report() };
  }

  it("normal state: the missing list offers the removal and each orphan group its deletion", () => {
    const { html } = renderVerify(reportState());
    expect(html).toContain('data-verify-remove-missing="true"');
    expect(html).toContain(VERIFY_COPY.remove_missing);
    expect(html).toContain('data-verify-delete="douyin/a/post/w9"');
    expect(html).toContain('data-verify-delete="douyin/b/like/w7"');
    expect(html).toContain(VERIFY_COPY.orphan_delete);
    // The two pre-existing disposals stay beside them.
    expect(html).toContain('data-verify-register="douyin/a/post/w9"');
    expect(html).toContain('data-verify-redownload="true"');
  });

  it("a registered group has nothing left to delete — its delete entry is gone", () => {
    const { html } = renderVerify({
      ...reportState(),
      registeredDirs: ["douyin/a/post/w9"],
    });
    expect(html).not.toContain('data-verify-delete="douyin/a/post/w9"');
    expect(html).toContain('data-verify-delete="douyin/b/like/w7"');
    expect(html).toContain('data-verify-registered="douyin/a/post/w9"');
  });

  it("a clean report offers neither entry", () => {
    const { html } = renderVerify({
      ...initialVerifyState(),
      phase: "report",
      report: normalizeVerifyReport({ entries_checked: 1, files_checked: 1 }),
    });
    expect(html).toContain(
      VERIFY_COPY.summary_ok.replace("{{entries}}", "1").replace("{{files}}", "1"),
    );
    expect(html).not.toContain("data-verify-remove-missing");
    expect(html).not.toContain("data-verify-delete=");
  });

  it("hostile state: a report payload without its lists renders as nothing to report instead of crashing", () => {
    // The hostile payload reaches the component unnormalized — the
    // dialog's own normalization is what keeps the page up.
    const hostile: VerifyState = {
      ...initialVerifyState(),
      phase: "report",
      report: { entries_checked: 3 } as unknown as VerifyReport,
    };
    const { html } = renderVerify(hostile);
    expect(html).toContain(VERIFY_COPY.title);
    expect(html).toContain(
      VERIFY_COPY.summary_ok.replace("{{entries}}", "3").replace("{{files}}", "0"),
    );
    expect(html).not.toContain("data-verify-remove-missing");
    expect(html).not.toContain("data-verify-delete=");
  });

  it("hostile state: a malformed row inside a list is contained by the normalization", () => {
    const hostile = normalizeVerifyReport({
      entries_checked: 2,
      missing: [
        null,
        { work_id: "w2" },
        { platform: "douyin", work_id: "w3", files: "not-a-list" },
      ],
      orphans: "not-a-list",
    });
    const { html } = renderVerify({ ...initialVerifyState(), phase: "report", report: hostile });
    expect(html).toContain('data-verify-missing="true"');
    expect(html).toContain(VERIFY_COPY.missing_title.replace("{{count}}", "2"));
    expect(html).not.toContain("data-verify-delete=");
  });

  it("hostile state: a failed verify shows the error face with neither cleanup entry", () => {
    const { html } = renderVerify({
      ...initialVerifyState(),
      phase: "error",
      errorCode: "disk_error",
    });
    expect(html).toContain(VERIFY_COPY.errors.failed);
    expect(html).not.toContain("data-verify-remove-missing");
    expect(html).not.toContain("data-verify-delete=");
  });

  it("rendering never fires the cleanup requests", () => {
    // The entries are plain buttons wired to the callbacks; SSR cannot
    // click, so the routing is pinned by presence plus the wiring test
    // in the reducer suite (the request events the handlers dispatch).
    const { onRemoveMissing, onDeleteOrphan } = renderVerify(reportState());
    expect(onRemoveMissing).not.toHaveBeenCalled();
    expect(onDeleteOrphan).not.toHaveBeenCalled();
  });
});

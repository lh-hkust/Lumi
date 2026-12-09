import { describe, expect, it } from "vitest";

import { LABEL_MAX_CHARS, type AccountRecord, type DeletePreview } from "@/lib/accounts";
import {
  accountsReducer,
  auditTimestamp,
  draftChanged,
  initialAccountsState,
  removeAccount,
  replaceAccount,
  statusTone,
  upsertAccount,
  validateLabelDraft,
  type AccountsEvent,
  type LabelEditState,
} from "@/lib/accounts-state";

// The L3 scenario suite (T 3.1's test strategy; T 3.2 adds the J4
// flows): fixture accounts drive the pure accounts state machine —
// the label inline-edit flow (H1: start → draft → commit/refuse), the
// delete-confirmation flow (IA-05/A2: preview → confirm →
// succeed/refuse), the J4 login placeholder (step 2's signing-in
// state; E's abandonment leaves no ghost account), and the
// paste-Cookie dialog (FR-AC-02: open → draft → submit →
// land/refuse-with-a-specific-code). The page is thin wiring (IPC in,
// events out).

/** A fixture account card. */
function account(accountId: string, overrides: Partial<AccountRecord> = {}): AccountRecord {
  return {
    account_id: accountId,
    platform: "douyin",
    label: "Personal",
    status: "active",
    created_at: "2026-12-04T01:00:00Z",
    last_validated_at: "2026-12-04T02:00:00Z",
    last_used_at: null,
    ...overrides,
  };
}

/** Drives the reducer from the initial state, returning the final one. */
function drive(events: AccountsEvent[]): ReturnType<typeof accountsReducer> {
  return events.reduce(accountsReducer, initialAccountsState());
}

/** A fixture delete preview. */
function preview(target: AccountRecord): DeletePreview {
  return {
    account: target,
    bound_tasks: [
      { task_id: 7, display_name: "Daily backup" },
      { task_id: 8, display_name: null },
    ],
  };
}

describe("the label inline edit (H1)", () => {
  it("starts from the current label and tracks the draft", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "label_draft_changed", value: " Work " },
    ]);
    expect(state.editing).toEqual({
      account_id: "a-1",
      draft: " Work ",
      saving: false,
      error: null,
    });
  });

  it("commits: the save replaces exactly the edited row and closes the edit", () => {
    const rows = [account("a-1"), account("a-2", { label: "douyin" })];
    const state = drive([
      { type: "accounts_loaded", accounts: rows },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "label_save_started" },
      { type: "label_save_succeeded", account: account("a-1", { label: "Work" }) },
    ]);
    expect(state.editing).toBeNull();
    expect(state.accounts.map((row) => row.label)).toEqual(["Work", "douyin"]);
    // The untouched row keeps its identity (structural sharing).
    expect(state.accounts[1]).toBe(rows[1]);
  });

  it("refuses inline: the edit stays open, the draft survives, busy clears", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "label_draft_changed", value: "Work" },
      { type: "label_save_started" },
      { type: "label_save_failed", code: "account_label_invalid" },
    ]);
    expect(state.editing?.saving).toBe(false);
    expect(state.editing?.draft).toBe("Work");
    expect(state.editing?.error).toBe("account_label_invalid");
    expect(state.accounts[0].label).toBe("Personal");
  });

  it("cancels without touching the row", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "label_draft_changed", value: "Work" },
      { type: "label_edit_canceled" },
    ]);
    expect(state.editing).toBeNull();
    expect(state.accounts[0].label).toBe("Personal");
  });

  it("guards: a second save-start is a no-op while one is in flight", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "label_save_started" },
      { type: "label_save_started" },
    ]);
    expect(state.editing?.saving).toBe(true);
  });

  it("a fresh list closes the open edit (its account may be gone)", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "accounts_loaded", accounts: [account("a-2", { label: "Work" })] },
    ]);
    expect(state.editing).toBeNull();
    expect(state.accounts).toHaveLength(1);
  });
});

describe("the delete confirmation (IA-05 / FR-AC-04-A2)", () => {
  it("the preview opens the dialog and closes any open label edit", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "label_edit_started", account_id: "a-1", label: "Personal" },
      { type: "delete_preview_loaded", preview: preview(account("a-1")) },
    ]);
    expect(state.editing).toBeNull();
    expect(state.deleting?.preview.bound_tasks).toHaveLength(2);
    expect(state.deleting?.preview.account.account_id).toBe("a-1");
  });

  it("confirms: the row leaves the list and the dialog closes", () => {
    const state = drive([
      {
        type: "accounts_loaded",
        accounts: [account("a-1"), account("a-2", { label: "Work" })],
      },
      { type: "delete_preview_loaded", preview: preview(account("a-1")) },
      { type: "delete_confirm_started" },
      { type: "delete_succeeded", account_id: "a-1" },
    ]);
    expect(state.deleting).toBeNull();
    expect(state.accounts.map((row) => row.account_id)).toEqual(["a-2"]);
  });

  it("refuses inline: the dialog stays open with the code, busy clears", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "delete_preview_loaded", preview: preview(account("a-1")) },
      { type: "delete_confirm_started" },
      { type: "delete_failed", code: "account_delete_failed" },
    ]);
    expect(state.deleting?.busy).toBe(false);
    expect(state.deleting?.error).toBe("account_delete_failed");
    expect(state.accounts).toHaveLength(1);
  });

  it("closing is refused while the delete is in flight (FB-03)", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "delete_preview_loaded", preview: preview(account("a-1")) },
      { type: "delete_confirm_started" },
      { type: "delete_dialog_closed" },
    ]);
    expect(state.deleting?.busy).toBe(true);
  });

  it("a preview with no bound tasks renders the plain confirm copy", () => {
    const plain: DeletePreview = { account: account("a-1"), bound_tasks: [] };
    const state = drive([{ type: "delete_preview_loaded", preview: plain }]);
    expect(state.deleting?.preview.bound_tasks).toEqual([]);
  });
});

describe("the J4 login placeholder (FR-AC-01 step 2)", () => {
  it("shows while the WebView window is up and survives list refreshes", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "login_window_opened" },
      // A refresh mid-login keeps the placeholder (it is the login
      // flow's own state, not the list's).
      { type: "accounts_loaded", accounts: [account("a-1")] },
    ]);
    expect(state.loginInFlight).toBe(true);
  });

  it("lands: the ended flow clears the placeholder and the refresh adds the card", () => {
    const landed = account("a-2", { label: "douyin" });
    const state = drive([
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "active", outcome: null },
      { type: "accounts_loaded", accounts: [landed, account("a-1")] },
    ]);
    expect(state.loginInFlight).toBe(false);
    expect(state.accounts.map((row) => row.account_id)).toEqual(["a-2", "a-1"]);
  });

  it("abandoned: the placeholder goes and the list is untouched (E: no ghost account)", () => {
    const rows = [account("a-1")];
    const state = drive([
      { type: "accounts_loaded", accounts: rows },
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "user_close" },
    ]);
    expect(state.loginInFlight).toBe(false);
    // No card was added — the aborted login leaves no row anywhere.
    expect(state.accounts.map((row) => row.account_id)).toEqual(["a-1"]);
  });

  it("a window that failed to open clears the placeholder", () => {
    const state = drive([{ type: "login_window_opened" }, { type: "login_window_open_failed" }]);
    expect(state.loginInFlight).toBe(false);
  });
});

describe("the unfinished notice (T U.2 point 3 / U2-A4)", () => {
  it("a timeout leaves the timeout-grain notice behind (no ghost account)", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "timeout" },
    ]);
    expect(state.loginInFlight).toBe(false);
    expect(state.loginNotice).toBe("timeout");
    // No card was added — the timed-out login leaves no row.
    expect(state.accounts.map((row) => row.account_id)).toEqual(["a-1"]);
  });

  it("a user close leaves the user-close-grain notice behind", () => {
    const state = drive([
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "user_close" },
    ]);
    expect(state.loginNotice).toBe("user_close");
  });

  // U9-A3's reducer half: the unreachable grain rides the same
  // notice lane — the page's error face (retry + backup entries)
  // renders from this notice value.
  it("an unreachable login leaves the unreachable-grain notice behind (U9-A3)", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "unreachable" },
    ]);
    expect(state.loginInFlight).toBe(false);
    expect(state.loginNotice).toBe("unreachable");
    // No card was added — the unreachable login leaves no row.
    expect(state.accounts.map((row) => row.account_id)).toEqual(["a-1"]);
  });

  it("a landed flow clears any stale unreachable notice (the retry entry landed)", () => {
    const state = drive([
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "unreachable" },
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "active", outcome: null },
    ]);
    expect(state.loginNotice).toBeNull();
  });

  // U9-A4's reducer half: the unreachable notice's retry entry takes
  // the add lane again — a new attempt replaces the notice and the
  // guidance card takes the foreground.
  it("an unreachable notice is replaced by the next attempt (the retry entry runs, U9-A4)", () => {
    const state = drive([
      { type: "login_flow_ended", status: "aborted", outcome: "unreachable" },
      { type: "login_window_opened" },
    ]);
    expect(state.loginNotice).toBeNull();
    expect(state.loginInFlight).toBe(true);
  });

  // The unreachable face's backup entry: the paste dialog opens from
  // the notice's own entry (the page dispatches paste_dialog_opened
  // — the reducer's existing event, reused unchanged).
  it("the backup-method entry opens the paste dialog over the unreachable notice", () => {
    const state = drive([
      { type: "login_flow_ended", status: "aborted", outcome: "unreachable" },
      { type: "paste_dialog_opened" },
    ]);
    expect(state.pasting).toEqual({ draft: "", busy: false, error: null });
    // The notice stays visible behind the dialog (the user may cancel
    // the backup method and come back to the retry entry).
    expect(state.loginNotice).toBe("unreachable");
  });

  it("a landed flow clears any stale notice instead of leaving one", () => {
    const state = drive([
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "timeout" },
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "active", outcome: null },
    ]);
    expect(state.loginNotice).toBeNull();
  });

  it("the notice's own dismissal clears it", () => {
    const state = drive([
      { type: "login_flow_ended", status: "aborted", outcome: "timeout" },
      { type: "login_notice_dismissed" },
    ]);
    expect(state.loginNotice).toBeNull();
  });

  it("a new attempt replaces the outstanding notice (the retry entry runs)", () => {
    const state = drive([
      { type: "login_flow_ended", status: "aborted", outcome: "timeout" },
      { type: "login_window_opened" },
    ]);
    // The guidance card takes over; the old notice's retry entry is
    // what opened this window.
    expect(state.loginNotice).toBeNull();
    expect(state.loginInFlight).toBe(true);
  });

  // P2-1 (the lane split): a re-login lane outcome must not raise the
  // header notice — the expired card's own inline re-login button is
  // that lane's recovery entry, and the header notice's retry entry
  // would take the ADD lane and land a new row instead of recovering
  // the old one (the T 3.2 recorded behavior).
  it("a re-login lane abort leaves no notice (the expired card's own button is the recovery)", () => {
    const state = drive([
      { type: "relogin_started", account_id: "a-1" },
      { type: "login_flow_ended", status: "aborted", outcome: "user_close" },
    ]);
    expect(state.reloginInFlight).toBeNull();
    expect(state.loginNotice).toBeNull();
  });

  it("a re-login lane timeout leaves no notice either", () => {
    const state = drive([
      { type: "relogin_started", account_id: "a-1" },
      { type: "login_flow_ended", status: "aborted", outcome: "timeout" },
    ]);
    expect(state.loginNotice).toBeNull();
  });

  it("a re-login start clears any outstanding add-lane notice", () => {
    const state = drive([
      { type: "login_flow_ended", status: "aborted", outcome: "timeout" },
      { type: "relogin_started", account_id: "a-1" },
    ]);
    // The lane switch retires the add lane's notice — the expired
    // card's flow is now the foreground story.
    expect(state.loginNotice).toBeNull();
    expect(state.reloginInFlight).toBe("a-1");
  });

  it("an add-lane abort still raises the notice (the lane split's guard)", () => {
    const state = drive([
      { type: "login_window_opened" },
      { type: "login_flow_ended", status: "aborted", outcome: "user_close" },
    ]);
    expect(state.loginNotice).toBe("user_close");
  });
});

describe("the session_expired reminder (T 3.3 / ACC-02, FR-AC-05-A3)", () => {
  it("flips the named row's status to expired in place — no modal, no round trip", () => {
    const state = drive([
      {
        type: "accounts_loaded",
        accounts: [account("a-1"), account("a-2")],
      },
      { type: "session_expired", account_id: "a-1", platform: "douyin" },
    ]);
    // The badge's own data: the row flipped, its neighbors untouched
    // (the event names one account — the payload contract is
    // account_id + platform, nothing else).
    expect(state.accounts[0]).toMatchObject({ account_id: "a-1", status: "expired" });
    expect(state.accounts[1]).toMatchObject({ account_id: "a-2", status: "active" });
    // The rest of the row survived (identity, label, audit).
    expect(state.accounts[0].label).toBe("Personal");
  });

  it("an event for an unknown id (a row deleted in flight) is a no-op", () => {
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "session_expired", account_id: "gone", platform: "douyin" },
    ]);
    expect(state.accounts[0].status).toBe("active");
  });
});

describe("the re-login entry (FR-AC-06-A2, the expired card's recovery)", () => {
  it("marks the one expired row busy; the flow's active end clears it", () => {
    const state = drive([
      {
        type: "accounts_loaded",
        accounts: [account("a-1", { status: "expired" }), account("a-2")],
      },
      { type: "relogin_started", account_id: "a-1" },
    ]);
    expect(state.reloginInFlight).toBe("a-1");

    const recovered = drive([
      { type: "relogin_started", account_id: "a-1" },
      // The landed recovery: the login flow's own end event (the
      // refresh's accounts_loaded then carries the recovered card).
      { type: "login_flow_ended", status: "active", outcome: null },
    ]);
    expect(recovered.reloginInFlight).toBeNull();
  });

  it("an abandoned recovery clears the busy face and keeps the row expired", () => {
    const state = drive([
      { type: "relogin_started", account_id: "a-1" },
      { type: "login_flow_ended", status: "aborted", outcome: "user_close" },
    ]);
    expect(state.reloginInFlight).toBeNull();
  });

  it("a window that could not open clears the busy face (the row stays expired)", () => {
    const state = drive([
      { type: "relogin_started", account_id: "a-1" },
      { type: "relogin_window_failed" },
    ]);
    expect(state.reloginInFlight).toBeNull();
  });
});

describe("the paste-Cookie dialog (FR-AC-02 / the J4 paste variant)", () => {
  it("opens with an empty draft and clears the last landing's note", () => {
    const state = drive([
      {
        type: "paste_submit_succeeded",
        account: account("a-9"),
        skipped_lines: 2,
      },
      { type: "paste_dialog_opened" },
    ]);
    expect(state.pasting).toEqual({ draft: "", busy: false, error: null });
    expect(state.pasteNotice).toBeNull();
  });

  it("tracks the draft and clears the previous refusal on change", () => {
    const state = drive([
      { type: "paste_dialog_opened" },
      { type: "paste_draft_changed", value: "Cookie: sessionid=x" },
      { type: "paste_submit_failed", code: "account_paste_invalid" },
      { type: "paste_draft_changed", value: "Cookie: sessionid=y" },
    ]);
    expect(state.pasting?.draft).toBe("Cookie: sessionid=y");
    expect(state.pasting?.error).toBeNull();
  });

  it("guards: a second submit-start is a no-op while one is in flight", () => {
    const state = drive([
      { type: "paste_dialog_opened" },
      { type: "paste_draft_changed", value: "sessionid=x" },
      { type: "paste_submit_started" },
      { type: "paste_submit_started" },
    ]);
    expect(state.pasting?.busy).toBe(true);
    // Closing is refused while busy (FB-03).
    const closed = drive([
      { type: "paste_dialog_opened" },
      { type: "paste_submit_started" },
      { type: "paste_dialog_closed" },
    ]);
    expect(closed.pasting?.busy).toBe(true);
  });

  it("lands: the card heads the list, the dialog closes, the note shows ignored lines", () => {
    const landed = account("a-2", { label: "douyin" });
    const state = drive([
      { type: "accounts_loaded", accounts: [account("a-1")] },
      { type: "paste_dialog_opened" },
      { type: "paste_draft_changed", value: "Accept: x\nCookie: sessionid=y" },
      { type: "paste_submit_started" },
      { type: "paste_submit_succeeded", account: landed, skipped_lines: 1 },
    ]);
    expect(state.pasting).toBeNull();
    expect(state.accounts.map((row) => row.account_id)).toEqual(["a-2", "a-1"]);
    expect(state.pasteNotice).toBe(1);
    // A clean landing carries no note.
    const clean = drive([
      { type: "paste_dialog_opened" },
      {
        type: "paste_submit_succeeded",
        account: account("a-3"),
        skipped_lines: 0,
      },
    ]);
    expect(clean.pasteNotice).toBeNull();
  });

  it("each refusal keeps the dialog open with its specific code (the draft survives)", () => {
    const codes = [
      "account_paste_empty",
      "account_paste_unparseable",
      "account_paste_missing_keys",
      "account_paste_invalid",
      "account_paste_unverifiable",
      "account_paste_failed",
    ];
    for (const code of codes) {
      const state = drive([
        { type: "paste_dialog_opened" },
        { type: "paste_draft_changed", value: "sessionid=x" },
        { type: "paste_submit_started" },
        { type: "paste_submit_failed", code },
      ]);
      expect(state.pasting?.busy).toBe(false);
      expect(state.pasting?.error).toBe(code);
      expect(state.pasting?.draft).toBe("sessionid=x");
      expect(state.accounts).toHaveLength(0);
    }
  });
});

describe("the label rules (the Rust use case's mirror)", () => {
  it("trims, rejects empty, and bounds the length in characters", () => {
    expect(validateLabelDraft("  Personal  ")).toBe("Personal");
    expect(validateLabelDraft("personal")).toBe("personal");
    expect(validateLabelDraft("   ")).toBeNull();
    expect(validateLabelDraft("")).toBeNull();
    // Multi-byte text counts characters, not bytes: 64 two-byte
    // chars pass, the 65th fails (the Rust rule's mirror — its own
    // suite covers CJK labels; this gate keeps src/ ASCII-clean).
    const sixtyFour = "é".repeat(LABEL_MAX_CHARS);
    expect(validateLabelDraft(sixtyFour)).toBe(sixtyFour);
    expect(validateLabelDraft(`${sixtyFour}é`)).toBeNull();
    expect(validateLabelDraft("x".repeat(LABEL_MAX_CHARS + 1))).toBeNull();
  });

  it("reports whether the draft differs from the label it replaces", () => {
    const edit = (draft: string): LabelEditState => ({
      account_id: "a-1",
      draft,
      saving: false,
      error: null,
    });
    expect(draftChanged(edit(" Work "), "Personal")).toBe(true);
    expect(draftChanged(edit(" Personal "), "Personal")).toBe(false);
  });
});

describe("the card projection helpers", () => {
  it("maps every session status onto a badge tone", () => {
    expect(statusTone("active")).toBe("default");
    expect(statusTone("expired")).toBe("danger");
    expect(statusTone("logging_in")).toBe("muted");
    expect(statusTone("aborted")).toBe("muted");
  });

  it("formats audit timestamps and passes null through", () => {
    expect(auditTimestamp(null)).toBeNull();
    expect(auditTimestamp("not-a-date")).toBeNull();
    const formatted = auditTimestamp("2026-12-04T01:00:00Z");
    expect(formatted).not.toBeNull();
    expect(new Date(formatted ?? 0).getFullYear()).toBeGreaterThan(2020);
  });

  it("replace/remove keep the untouched rows' identity", () => {
    const a = account("a-1");
    const b = account("a-2");
    expect(replaceAccount([a, b], account("a-2", { label: "Work" }))[0]).toBe(a);
    expect(removeAccount([a, b], "a-1")).toEqual([b]);
  });

  it("upsert heads a new card and updates an existing one in place", () => {
    const a = account("a-1");
    const b = account("a-2");
    expect(upsertAccount([a], b)).toEqual([b, a]);
    const updated = account("a-1", { label: "Work" });
    expect(upsertAccount([a, b], updated)).toEqual([updated, b]);
  });
});

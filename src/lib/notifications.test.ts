import { listen } from "@tauri-apps/api/event";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  NOTIFICATION_NAVIGATE_EVENT,
  navigableRoute,
  onNotificationNavigate,
  type NotificationRoute,
} from "@/lib/notifications";

// The frontend half of a notification's action (T 4.2 / FR-SH-12-H1): the
// shell's `notification:navigate` payload becomes a navigation — and only
// when it names a page the notifications may open. The payload crosses the
// IPC boundary, so the hostile shapes (missing, wrong type, an unknown
// route) are table-tested against the same gate the live subscription uses.

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(),
}));

/** One shell event as the Tauri listener receives it. */
type ShellEvent = { payload: unknown };

let captured: (event: ShellEvent) => void = () => undefined;

afterEach(() => {
  captured = () => undefined;
  vi.clearAllMocks();
});

describe("navigableRoute (the gate)", () => {
  it("accepts exactly the two pages a notification may open", () => {
    expect(navigableRoute("/tasks")).toBe("/tasks");
    expect(navigableRoute("/accounts")).toBe("/accounts");
  });

  it.each([
    ["a missing payload", undefined],
    ["null", null],
    ["a number", 42],
    ["an object", { route: "/tasks" }],
    ["an array", ["/tasks"]],
    ["an empty string", ""],
    ["a path with a query", "/tasks?run=1"],
    ["another page of the app", "/settings"],
    ["a deeper path", "/tasks/1"],
    ["a relative spelling", "tasks"],
  ])("drops %s", (_label, payload) => {
    expect(navigableRoute(payload)).toBeNull();
  });
});

describe("onNotificationNavigate (the subscription)", () => {
  /** Installs the subscription and returns the navigator's call log. */
  async function subscribe(): Promise<NotificationRoute[][]> {
    const navigate = vi.fn<(route: NotificationRoute) => void>();
    vi.mocked(listen).mockImplementation(async (_name, handler) => {
      captured = handler as (event: ShellEvent) => void;
      return () => undefined;
    });
    await onNotificationNavigate(navigate);
    expect(listen).toHaveBeenCalledWith(NOTIFICATION_NAVIGATE_EVENT, expect.any(Function));
    return navigate.mock.calls;
  }

  it("subscribes to the shell's event and navigates once per valid payload", async () => {
    const calls = await subscribe();

    captured({ payload: "/tasks" });
    captured({ payload: "/accounts" });
    captured({ payload: "/accounts" });
    expect(calls).toEqual([["/tasks"], ["/accounts"], ["/accounts"]]);
  });

  it("navigates nowhere for a hostile payload", async () => {
    const calls = await subscribe();

    for (const payload of [undefined, null, 7, { route: "/tasks" }, "/settings", "tasks"]) {
      captured({ payload });
    }
    expect(calls).toEqual([]);
  });
});

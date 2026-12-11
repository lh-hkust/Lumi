import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Notification navigation (T 4.2 / FR-SH-12-H1): the frontend half of a
 * notification's action.
 *
 * When the user acts on a system notification, the shell raises the main
 * window and emits one event naming the page to show
 * (`notification:navigate`, emitted by `app::notification::activate` in
 * Rust). This module turns that payload into a navigation — and nothing
 * else: an activation may only open a page the notifications name, so a
 * payload that is not one of those routes is dropped, whatever put it on
 * the channel.
 */

/** The shell's event for a notification's action. */
export const NOTIFICATION_NAVIGATE_EVENT = "notification:navigate";

/** The pages a notification may open: the task center, or the accounts page. */
export type NotificationRoute = "/tasks" | "/accounts";

const NOTIFICATION_ROUTES: readonly NotificationRoute[] = ["/tasks", "/accounts"];

/** The route an activation payload names; `null` for anything else. */
export function navigableRoute(payload: unknown): NotificationRoute | null {
  return typeof payload === "string" && (NOTIFICATION_ROUTES as readonly string[]).includes(payload)
    ? (payload as NotificationRoute)
    : null;
}

/**
 * Subscribes to notification activations for as long as the caller keeps
 * the returned unlisten. Each valid payload navigates once; a payload that
 * names no known route does nothing.
 */
export function onNotificationNavigate(
  navigate: (route: NotificationRoute) => void,
): Promise<UnlistenFn> {
  return listen<unknown>(NOTIFICATION_NAVIGATE_EVENT, (event) => {
    const route = navigableRoute(event.payload);
    if (route !== null) navigate(route);
  });
}

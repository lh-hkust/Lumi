import { RouterProvider, createHashRouter } from "react-router";
import i18next from "i18next";

import { AppLayout } from "@/layouts/app-layout";
import { AccountsPage } from "@/pages/accounts-page";
// DesignPage is imported statically but only referenced inside the DEV branch.
// In production builds import.meta.env.DEV is replaced with false, the if-block
// is dead-code-eliminated, and Vite tree-shakes the now-unreferenced import.
import { DesignPage } from "@/pages/design-page";
import { LibraryPage } from "@/pages/library-page";
import { SchedulesPage } from "@/pages/schedules-page";
import { SettingsPage } from "@/pages/settings-page";
import { TasksPage } from "@/pages/tasks-page";

// Hash routing works both in `tauri dev` (http://localhost:1420) and in the
// bundled app (custom protocol), without server-side route fallbacks.

/** The route-level error element: a simple card with a reload button, no nav loss. */
function RouteError() {
  let message = "Something went wrong";
  let reloadLabel = "Reload page";
  try {
    message = i18next.t("library.browse.load_failed") || message;
    reloadLabel = i18next.t("library.browse.retry") || reloadLabel;
  } catch {
    // i18next not yet initialised — the hardcoded fallbacks above stand.
  }
  return (
    <div className="text-destructive flex min-h-[120px] flex-col items-start gap-2 p-6">
      <p className="text-sm font-medium">{message}</p>
      <button
        type="button"
        onClick={() => window.location.reload()}
        className="bg-secondary text-secondary-foreground mt-1 rounded-md border px-3 py-1 text-xs"
      >
        {reloadLabel}
      </button>
    </div>
  );
}

const primaryRoutes = [
  { index: true, element: <LibraryPage /> },
  { path: "tasks", element: <TasksPage /> },
  { path: "accounts", element: <AccountsPage /> },
  { path: "schedules", element: <SchedulesPage /> },
  { path: "settings", element: <SettingsPage /> },
];

// The internal design-system demo (T 0.6) is a dev-only route: it is
// not part of the five primary pages and is gated behind import.meta.env.DEV
// so Vite tree-shakes the DesignPage module from the production bundle.
if (import.meta.env.DEV) {
  primaryRoutes.push({ path: "design", element: <DesignPage /> });
}

const router = createHashRouter([
  {
    path: "/",
    element: <AppLayout />,
    errorElement: <RouteError />,
    children: primaryRoutes,
  },
]);

export function App() {
  return <RouterProvider router={router} />;
}

import { RouterProvider, createHashRouter } from "react-router";

import { AppLayout } from "@/layouts/app-layout";
import { AccountsPage } from "@/pages/accounts-page";
import { LibraryPage } from "@/pages/library-page";
import { SchedulesPage } from "@/pages/schedules-page";
import { SettingsPage } from "@/pages/settings-page";
import { TasksPage } from "@/pages/tasks-page";

// Hash routing works both in `tauri dev` (http://localhost:1420) and in the
// bundled app (custom protocol), without server-side route fallbacks.
const router = createHashRouter([
  {
    path: "/",
    element: <AppLayout />,
    children: [
      { index: true, element: <LibraryPage /> },
      { path: "tasks", element: <TasksPage /> },
      { path: "accounts", element: <AccountsPage /> },
      { path: "schedules", element: <SchedulesPage /> },
      { path: "settings", element: <SettingsPage /> },
    ],
  },
]);

export function App() {
  return <RouterProvider router={router} />;
}

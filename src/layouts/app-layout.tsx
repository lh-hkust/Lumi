import type { LucideIcon } from "lucide-react";
import { CalendarClock, ClipboardList, Library, Settings, Users } from "lucide-react";
import { NavLink, Outlet, useLocation, useNavigate } from "react-router";
import { useTranslation } from "react-i18next";
import { useEffect } from "react";

import { appButtonVariants } from "@/components/app/app-button";
import { ErrorBoundary } from "@/components/error-boundary";
import { UpdateBanner } from "@/components/update-banner";
import { createGlobalNavKeyDown } from "@/lib/global-nav-keys";
import { onNotificationNavigate } from "@/lib/notifications";
import { cn } from "@/lib/utils";

// One-screen navigation: narrow left rail + main content area.
// Five primary pages (IA §1): Library / Tasks / Accounts / Schedules / Settings.
const PRIMARY_NAV = [
  { to: "/", labelKey: "nav.library", icon: Library },
  { to: "/tasks", labelKey: "nav.tasks", icon: ClipboardList },
  { to: "/accounts", labelKey: "nav.accounts", icon: Users },
  { to: "/schedules", labelKey: "nav.schedules", icon: CalendarClock },
] as const;

// Every nav label is a translation key; keep in sync with src/locales.
type NavLabelKey = "nav.library" | "nav.tasks" | "nav.accounts" | "nav.schedules" | "nav.settings";

function NavItem({
  to,
  labelKey,
  icon: Icon,
}: {
  to: string;
  labelKey: NavLabelKey;
  icon: LucideIcon;
}) {
  const { t } = useTranslation();
  return (
    <NavLink
      to={to}
      end={to === "/"}
      className={({ isActive }) =>
        cn(
          appButtonVariants({ variant: "ghost" }),
          "w-full justify-start gap-2",
          isActive && "bg-accent",
        )
      }
    >
      <Icon className="size-4" />
      <span>{t(labelKey)}</span>
    </NavLink>
  );
}

export function AppLayout() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { pathname } = useLocation();

  // IA-02's other two thirds (T U.5 batch D): Ctrl+1..5 switch the five
  // primary pages, Ctrl+, opens Settings — a single window keydown
  // listener. The key -> route mapping, the typing exemption, and the
  // exact-modifier match live in the pure module (table-tested there);
  // this effect is only the thin window wiring. `pathname` is a dep so
  // the already-on-target no-op check always sees the current route
  // (hash routing: window.location.pathname is always "/", the router's
  // pathname is the real one); already-on-target is a no-op inside the
  // handler.
  useEffect(() => {
    const onKeyDown = createGlobalNavKeyDown({
      navigate,
      currentPathname: () => pathname,
    });
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [navigate, pathname]);

  // T 4.2 (FR-SH-12-H1): a notification's action arrives as one shell
  // event naming the page to show. Which payloads count as a route is the
  // pure module's rule (table-tested there); this effect is only the
  // subscription wiring. Without the bridge the subscription never opens —
  // a browser preview has no notifications to act on.
  useEffect(() => {
    const promise = onNotificationNavigate((route) => navigate(route));
    void promise.catch(() => undefined);
    return () => {
      void promise.then(
        (unlisten) => unlisten(),
        () => undefined,
      );
    };
  }, [navigate]);

  return (
    <div className="flex h-screen">
      <aside className="flex w-sidebar shrink-0 flex-col border-r bg-sidebar text-sidebar-foreground">
        <div className="px-4 py-4 text-sm font-semibold tracking-wide">{t("app.title")}</div>
        <nav className="flex flex-col gap-1 px-2">
          {PRIMARY_NAV.map((item) => (
            <NavItem key={item.to} {...item} />
          ))}
        </nav>
        <div className="mt-auto flex flex-col gap-1 border-t px-2 py-2">
          <NavItem to="/settings" labelKey="nav.settings" icon={Settings} />
        </div>
      </aside>
      <main className="flex min-w-0 flex-1 flex-col overflow-auto bg-background text-foreground">
        {/* T 4.5 (FR-SH-06): the non-blocking update banner; see the
            update-banner module for its state machine. */}
        <div className="px-4 pt-3">
          <UpdateBanner />
        </div>
        <ErrorBoundary>
          <Outlet />
        </ErrorBoundary>
      </main>
    </div>
  );
}

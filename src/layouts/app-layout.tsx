import type { LucideIcon } from "lucide-react";
import { CalendarClock, ClipboardList, Library, Settings, Users } from "lucide-react";
import { NavLink, Outlet } from "react-router";
import { useTranslation } from "react-i18next";

import { LanguageSwitch } from "@/components/language-switch";
import { buttonVariants } from "@/components/ui/button";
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
          buttonVariants({ variant: "ghost" }),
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
  return (
    <div className="flex h-screen">
      <aside className="flex w-52 shrink-0 flex-col border-r bg-sidebar text-sidebar-foreground">
        <div className="px-4 py-4 text-sm font-semibold tracking-wide">{t("app.title")}</div>
        <nav className="flex flex-col gap-1 px-2">
          {PRIMARY_NAV.map((item) => (
            <NavItem key={item.to} {...item} />
          ))}
        </nav>
        <div className="mt-auto flex flex-col gap-1 border-t px-2 py-2">
          <NavItem to="/settings" labelKey="nav.settings" icon={Settings} />
          {/* Temporary language switch for the T 0.7 pipeline check; the
              settings page (T 0.8) replaces it with an App* control. */}
          <LanguageSwitch />
        </div>
      </aside>
      <main className="flex min-w-0 flex-1 flex-col overflow-auto bg-background text-foreground">
        <Outlet />
      </main>
    </div>
  );
}

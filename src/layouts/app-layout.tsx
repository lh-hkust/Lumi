import type { LucideIcon } from "lucide-react";
import { CalendarClock, ClipboardList, Library, Settings, Users } from "lucide-react";
import { NavLink, Outlet } from "react-router";

import { buttonVariants } from "@/components/ui/button";
import { cn } from "@/lib/utils";

// One-screen navigation: narrow left rail + main content area.
// Five primary pages (IA §1): Library / Tasks / Accounts / Schedules / Settings.
const PRIMARY_NAV = [
  { to: "/", label: "收藏", icon: Library },
  { to: "/tasks", label: "任务", icon: ClipboardList },
  { to: "/accounts", label: "账号", icon: Users },
  { to: "/schedules", label: "计划", icon: CalendarClock },
] as const;

function NavItem({ to, label, icon: Icon }: { to: string; label: string; icon: LucideIcon }) {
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
      <span>{label}</span>
    </NavLink>
  );
}

export function AppLayout() {
  return (
    <div className="flex h-screen">
      <aside className="flex w-52 shrink-0 flex-col border-r bg-sidebar text-sidebar-foreground">
        <div className="px-4 py-4 text-sm font-semibold tracking-wide">拾光 LumiCatch</div>
        <nav className="flex flex-col gap-1 px-2">
          {PRIMARY_NAV.map((item) => (
            <NavItem key={item.to} {...item} />
          ))}
        </nav>
        <div className="mt-auto flex flex-col gap-1 border-t px-2 py-2">
          <NavItem to="/settings" label="设置" icon={Settings} />
        </div>
      </aside>
      <main className="flex min-w-0 flex-1 flex-col overflow-auto bg-background text-foreground">
        <Outlet />
      </main>
    </div>
  );
}

import type { LucideIcon } from "lucide-react";
import {
  CalendarClock,
  ClipboardList,
  Library,
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  Settings,
  Users,
} from "lucide-react";
import { NavLink, Outlet, useLocation, useNavigate } from "react-router";
import { useTranslation } from "react-i18next";
import { useEffect, useState } from "react";

import { AmbientField } from "@/components/app/ambient-field";
import { AppButton } from "@/components/app/app-button";
import { BrandLogo } from "@/components/app/brand-logo";
import { ErrorBoundary } from "@/components/error-boundary";
import { UpdateBanner } from "@/components/update-banner";
import { createGlobalNavKeyDown } from "@/lib/global-nav-keys";
import { onNotificationNavigate } from "@/lib/notifications";
import { cn } from "@/lib/utils";
import { useTheme } from "@/theme-provider";
import { platformOf } from "@/layouts/platform";
import { COMPACT_MEDIA_QUERY, resolveSidebarState } from "@/layouts/sidebar-state";

// One-screen navigation (M6 T6.5 A1, the Mac-style shell): a static-chrome
// nav rail (opaque sidebar base + a pure-CSS sheen, PB-2) beside an inset
// floating content card (the motrix idea). Five primary pages (IA §1):
// Library / Tasks / Accounts / Schedules / Settings.
//
// The rail's width is the single token --sidebar-w (themes.md §2.4 P1-1):
// the collapsed state writes html[data-sidebar="collapsed"], which overrides
// the same token to 4rem — the existing w-sidebar utility follows through
// the --spacing-sidebar alias, no second width source. Night offers the
// user toggle; the compact breakpoint (<900px) collapses every theme.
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
      title={t(labelKey)}
      className={({ isActive }) =>
        cn(
          "nav-item group relative flex w-full items-center gap-2 rounded-md px-2.5 py-2 text-sm outline-none focus-visible:ring-2 focus-visible:ring-sidebar-ring/50",
          isActive
            ? "text-sidebar-accent-foreground font-semibold"
            : "text-sidebar-foreground",
        )
      }
    >
      {({ isActive }) => (
        <>
          {/* The hover/active fill is an opacity-animated overlay (A4:
              transform/opacity only, 150ms ease-out) — never a painted
              background-color transition. */}
          <span
            aria-hidden="true"
            className={cn(
              "bg-sidebar-accent absolute inset-0 rounded-md opacity-0 transition-opacity duration-150 ease-out group-hover:opacity-60",
              isActive && "opacity-100",
            )}
          />
          <Icon
            className={cn("relative size-4 shrink-0", isActive && "text-sidebar-primary")}
            aria-hidden="true"
          />
          <span className="nav-label relative truncate">{t(labelKey)}</span>
        </>
      )}
    </NavLink>
  );
}

export function AppLayout() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const { resolvedPreset } = useTheme();

  // — the rail's collapse state (A1): the compact breakpoint match plus
  // night's user toggle. The decision is the pure module's (table-tested
  // there); this is only the wiring. —
  const [compact, setCompact] = useState(false);
  const [userCollapsed, setUserCollapsed] = useState(false);
  const sidebar = resolveSidebarState(resolvedPreset, compact, userCollapsed);

  useEffect(() => {
    const media = window.matchMedia(COMPACT_MEDIA_QUERY);
    const onChange = () => setCompact(media.matches);
    onChange();
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);

  // The document attributes the CSS reads: the collapsed width token and
  // the platform face of the CJK font refinement (design-language §2.3).
  useEffect(() => {
    const root = document.documentElement;
    root.dataset.sidebar = sidebar.collapsed ? "collapsed" : "expanded";
    root.dataset.platform = platformOf(navigator.userAgent);
  }, [sidebar.collapsed]);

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
      <aside
        className="app-sidebar border-sidebar-border bg-sidebar text-sidebar-foreground flex w-sidebar shrink-0 flex-col border-r"
        data-app-sidebar="true"
        data-sidebar-collapsed={sidebar.collapsed ? "true" : "false"}
      >
        {/* The brand face (T6.4's primitive, wired here): the jar mark in
            the sidebar's primary ink beside the two-line wordmark. */}
        <div className="brand-row flex items-center gap-2 px-4 pt-4 pb-3">
          <BrandLogo size="lg" className="text-sidebar-primary" />
          <div className="brand-text min-w-0">
            <div className="truncate text-sm font-semibold tracking-wide">{t("app.brand")}</div>
            <div className="text-muted-foreground truncate text-xs">{t("app.brand_sub")}</div>
          </div>
        </div>
        <nav className="flex flex-col gap-1 px-2" aria-label={t("app.brand")}>
          {PRIMARY_NAV.map((item) => (
            <NavItem key={item.to} {...item} />
          ))}
        </nav>
        <p className="sidebar-note text-muted-foreground mt-auto px-4 pb-2 text-xs leading-relaxed">
          {t("app.sidebar_note")}
        </p>
        <div className="border-sidebar-border flex flex-col gap-1 border-t px-2 py-2">
          {sidebar.canToggle ? (
            <AppButton
              variant="ghost"
              size="sm"
              className="w-full justify-start gap-2"
              aria-label={
                sidebar.collapsed ? t("sidebar.expand") : t("sidebar.collapse")
              }
              title={sidebar.collapsed ? t("sidebar.expand") : t("sidebar.collapse")}
              onClick={() => setUserCollapsed((value) => !value)}
              data-sidebar-toggle="true"
            >
              {sidebar.collapsed ? (
                <PanelLeftOpenIcon className="size-4" aria-hidden="true" />
              ) : (
                <PanelLeftCloseIcon className="size-4" aria-hidden="true" />
              )}
              <span className="nav-label truncate">
                {sidebar.collapsed ? t("sidebar.expand") : t("sidebar.collapse")}
              </span>
            </AppButton>
          ) : null}
          <NavItem to="/settings" labelKey="nav.settings" icon={Settings} />
        </div>
      </aside>
      <main className="bg-background text-foreground relative flex min-w-0 flex-1 flex-col overflow-hidden">
        {/* Night's cinema atmosphere (A2, PB-8): a static cover-tone color
            field behind the content card — zero backdrop-filter. */}
        {resolvedPreset === "night" ? <AmbientField /> : null}
        {/* The inset floating content card (A1): m-2 + rounded-xl + the
            light elevation; night floats transparent over the field. */}
        <div className="content-card bg-background relative z-10 m-2 flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border shadow-elevation-1">
          {/* T 4.5 (FR-SH-06): the non-blocking update banner; see the
              update-banner module for its state machine. */}
          <div className="empty:hidden px-4 pt-3">
            <UpdateBanner />
          </div>
          <ErrorBoundary>
            {/* The theme's reading width (themes.md §2.4) governs the
                library reading surface only: warm fills, night caps at
                90rem, stream holds the ~600px timeline column. Tool faces
                (settings side nav + forms, tables) keep full width — the
                settings mockup is not a reading column; stream's 600px
                cramped its side nav (fix round). */}
            <div
              className="mx-auto flex min-h-0 w-full flex-1 flex-col overflow-y-auto"
              style={{ maxWidth: pathname === "/" ? "var(--content-max)" : "none" }}
              data-content-column="true"
            >
              <Outlet />
            </div>
          </ErrorBoundary>
        </div>
      </main>
    </div>
  );
}

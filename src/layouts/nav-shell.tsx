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
import { NavLink } from "react-router";
import { useTranslation } from "react-i18next";
import { useEffect, useState } from "react";

import { AppButton } from "@/components/app/app-button";
import { BrandLogo } from "@/components/app/brand-logo";
import { useTheme } from "@/theme-provider";
import { cn } from "@/lib/utils";
import { COMPACT_MEDIA_QUERY, resolveSidebarState } from "@/layouts/sidebar-state";

// One-screen navigation (M6 T6.5 A1, the Mac-style shell): a static-chrome
// nav rail (opaque sidebar base + a pure-CSS sheen, PB-2) beside an inset
// floating content card (the motrix idea). Five primary pages (IA §1):
// Library / Tasks / Accounts / Schedules / Settings.
//
// This module is the DESKTOP variant of the app shell's navigation face
// (Phase 6 T 6.1, multiplatform.md §4.3): the mobile variant lives in
// nav-shell.mobile.tsx behind the same `NavShell({ children })`
// interface, selected at build time by the Vite alias (vite.config.ts,
// TAURI_ENV_PLATFORM / LUMICATCH_VARIANT) — never at runtime by UA
// sniffing. The base file name IS the desktop variant (the streamyfin
// platform-file convention: base + platform-suffixed override).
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
type NavLabelKey =
  | "nav.library"
  | "nav.tasks"
  | "nav.accounts"
  | "nav.schedules"
  | "nav.settings";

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

/**
 * The desktop shell: the nav rail beside the content. Owns the rail's
 * collapse state (the compact breakpoint match plus night's user
 * toggle — the pure module's decision, this is only the wiring) and
 * writes the document attribute the CSS reads.
 */
export function NavShell({ children }: { children: React.ReactNode }) {
  const { t } = useTranslation();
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

  // The document attribute the CSS reads: the collapsed width token.
  useEffect(() => {
    document.documentElement.dataset.sidebar = sidebar.collapsed ? "collapsed" : "expanded";
  }, [sidebar.collapsed]);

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
      {children}
    </div>
  );
}

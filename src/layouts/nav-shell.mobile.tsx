import type { LucideIcon } from "lucide-react";
import { Library, PlusCircle, SearchIcon, Settings } from "lucide-react";
import { Link, useLocation, useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";
import { useEffect } from "react";

import { cn } from "@/lib/utils";
import {
  MOBILE_TAB_LABEL_KEYS,
  MOBILE_TAB_ROUTES,
  mobileTabActive,
  type MobileTabId,
} from "@/layouts/mobile-tabs";

// The MOBILE shell (Phase 6 T 6.1, FR-MD-01): the nav rail becomes a
// bottom tab bar (elk NavBottom's idea — the MIT-licensed thought of a
// thumb-reachable, non-intrusive, persistent bottom navigation; the
// implementation here is our own react-router links over our tokens,
// no elk code is copied — the attribution line rides in
// docs/explanation/design-language.md §10.2's standing elk entry).
//
// Same interface as the desktop variant (multiplatform.md §4.3 —
// nav-shell.tsx): `NavShell({ children })` wraps the content column;
// the file is selected at build time by the Vite alias
// (TAURI_ENV_PLATFORM / LUMICATCH_VARIANT), never by runtime UA
// sniffing. The tab destinations are the D3 mapping (the ruling's
// reasoning: interaction/information-architecture-mobile.md): three
// views of the SAME library route (browse / search / add) plus
// settings — the demoted tasks/accounts/schedules pages stay one
// settings-section or toast link away, and /tasks progress rows ride
// inline on the add view.
//
// Touch budget (multiplatform.md §3): every tab is a real link
// (keyboard/screen-reader reachable) sized from the touch tokens
// (--tabbar-h / --touch-target-min in index.css — the parity test
// binds the TS/CSS pair); the bar is opaque chrome (no translucency,
// no backdrop-filter — PB-1/PB-2, the mobile GPU budget's hard line)
// and reserves the safe-area inset for home indicators.

/** The four tabs in bar order with their icons. */
const MOBILE_TABS: readonly { id: MobileTabId; icon: LucideIcon }[] = [
  { id: "library", icon: Library },
  { id: "search", icon: SearchIcon },
  { id: "add", icon: PlusCircle },
  { id: "settings", icon: Settings },
];

function TabItem({ id, icon: Icon }: { id: MobileTabId; icon: LucideIcon }) {
  const { t } = useTranslation();
  const { pathname } = useLocation();
  const [searchParams] = useSearchParams();
  // The active decision is the pure module's (table-tested there);
  // this is only the wiring.
  const active = mobileTabActive(id, pathname, searchParams.get("view"));
  return (
    <Link
      to={MOBILE_TAB_ROUTES[id]}
      aria-current={active ? "page" : undefined}
      data-mobile-tab={id}
      className={cn(
        "flex min-w-0 flex-1 flex-col items-center justify-center gap-0.5 rounded-md outline-none",
        active
          ? "text-sidebar-primary"
          : "text-muted-foreground focus-visible:text-foreground",
      )}
      style={{
        minHeight: "var(--tabbar-h)",
        minWidth: "var(--touch-target-min)",
      }}
    >
      <Icon className="size-5 shrink-0" aria-hidden="true" />
      <span className="w-full truncate text-center text-xs leading-none">{t(MOBILE_TAB_LABEL_KEYS[id])}</span>
    </Link>
  );
}

/**
 * The mobile shell: the content column above the bottom tab bar. The
 * tab bar is static opaque chrome; the content keeps the shared inset
 * card treatment. The mount effect writes the variant attribute the
 * shared stylesheet scopes its mobile rules to (index.css's
 * html[data-app-variant="mobile"] face).
 */
export function NavShell({ children }: { children: React.ReactNode }) {
  const { t } = useTranslation();

  // The tab bar never participates in scrolling; the safe-area inset
  // (the home indicator, a real device's env()) is reserved by the
  // padding class below — zero in a desktop preview.
  useEffect(() => {
    document.documentElement.dataset.appVariant = "mobile";
  }, []);

  return (
    <div className="flex h-screen flex-col">
      {children}
      <nav
        data-mobile-tabbar="true"
        aria-label={t("app.brand")}
        className="mobile-tabbar border-sidebar-border bg-sidebar text-sidebar-foreground flex shrink-0 items-stretch gap-1 border-t px-2 pb-[env(safe-area-inset-bottom)] pt-1"
      >
        {MOBILE_TABS.map((tab) => (
          <TabItem key={tab.id} id={tab.id} icon={tab.icon} />
        ))}
      </nav>
    </div>
  );
}

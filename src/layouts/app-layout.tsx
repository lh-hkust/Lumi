import { Outlet, useLocation, useNavigate } from "react-router";
import { useEffect } from "react";

import { AmbientField } from "@/components/app/ambient-field";
import { ErrorBoundary } from "@/components/error-boundary";
import { UpdateBanner } from "@/components/update-banner";
import { createGlobalNavKeyDown } from "@/lib/global-nav-keys";
import { onNotificationNavigate } from "@/lib/notifications";
import { shellCapabilities } from "@/lib/shell-capabilities";
import { useTheme } from "@/theme-provider";
import { platformOf } from "@/layouts/platform";
import { NavShell } from "@/layouts/nav-shell";

// The app frame (M6 T6.5 A1 + Phase 6 T 6.1): the platform variant's
// navigation shell (the desktop rail / the mobile bottom tab bar —
// same `NavShell({ children })` interface, selected at BUILD time by
// the Vite alias over TAURI_ENV_PLATFORM / LUMICATCH_VARIANT, see
// vite.config.ts and multiplatform.md §4.3) wrapping the shared content
// column. Everything variant-neutral stays here: the theme effects,
// IA-02's global keys, the notification navigation, the update banner,
// the error boundary, and the reading-width column.
//
// The rail's collapse state (desktop) moved into nav-shell.tsx; the
// mobile shell owns the tab bar. The document attributes the CSS
// reads: data-platform (the CJK font face) here, data-sidebar and
// data-app-variant in the shells that own those faces.
export function AppLayout() {
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const { resolvedPreset } = useTheme();

  // The platform face of the CJK font refinement (design-language
  // §2.3) writes data-platform on <html>: pure UA→bucket resolution
  // (table-tested in platform.test.ts — the T 6.1 ruling: Android
  // folds into the linux font bucket, iPhone/iPad into darwin).
  useEffect(() => {
    document.documentElement.dataset.platform = platformOf(navigator.userAgent);
  }, []);

  // T 6.3 (FR-MD-03-A2): warm the shell's capability declaration at
  // mount — one IPC round-trip the whole page load shares (the update
  // banner's gated check, the settings sections' option trim, the
  // language switch's tray refresh all read the same memoized
  // promise). Warming it here means the declaration is resolved before
  // the first settings page can render, so the mobile trim settles
  // without a visible intermediate state; the desktop answer
  // (all-capable) changes nothing.
  useEffect(() => {
    void shellCapabilities();
  }, []);

  // IA-02's other two thirds (T U.5 batch D): Ctrl+1..5 switch the five
  // primary pages, Ctrl+, opens Settings — a single window keydown
  // listener. The key -> route mapping, the typing exemption, and the
  // exact-modifier match live in the pure module (table-tested there);
  // this effect is only the thin window wiring. `pathname` is a dep so
  // the already-on-target no-op check always sees the current route
  // (hash routing: window.location.pathname is always "/", the router's
  // pathname is the real one); already-on-target is a no-op inside the
  // handler. Kept in both variants: the mobile build carries it for
  // tablets with attached keyboards (FR-MD-06's 6c lane reuses it).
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
    <NavShell>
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
    </NavShell>
  );
}

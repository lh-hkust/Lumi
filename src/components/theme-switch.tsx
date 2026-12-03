import { useTranslation } from "react-i18next";

import { SUPPORTED_THEMES, isSupportedTheme } from "@/theme";
import { useTheme } from "@/theme-provider";

// Minimal theme control for the T 0.6 switch-pipeline verification only.
// The real settings page (T 0.8) rebuilds it on top of the App* primitives;
// styling intentionally stays unpolished (native select + Tailwind classes),
// mirroring the language switch beside it.
export function ThemeSwitch() {
  const { t } = useTranslation();
  const { theme, setTheme } = useTheme();

  return (
    <label className="flex items-center justify-between gap-2 px-2 py-1 text-xs">
      <span className="text-muted-foreground">{t("settings.theme")}</span>
      <select
        className="h-7 w-24 rounded-md border border-sidebar-border bg-sidebar px-1.5 text-xs text-sidebar-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring"
        value={theme}
        onChange={(event) => {
          const next = event.target.value;
          if (isSupportedTheme(next)) {
            setTheme(next);
          }
        }}
      >
        {SUPPORTED_THEMES.map((option) => (
          <option key={option} value={option}>
            {t(`settings.theme_options.${option}`)}
          </option>
        ))}
      </select>
    </label>
  );
}

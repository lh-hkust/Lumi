import { useTranslation } from "react-i18next";

import { DEFAULT_LANGUAGE, SUPPORTED_LANGUAGES, isSupportedLanguage, setLanguage } from "@/i18n";

// Minimal language control for the T 0.7 switch-pipeline verification only.
// The real settings page (T 0.8) rebuilds it on top of the App* primitives;
// styling intentionally stays unpolished (native select + Tailwind classes).
export function LanguageSwitch() {
  const { t, i18n } = useTranslation();
  const current = isSupportedLanguage(i18n.resolvedLanguage)
    ? i18n.resolvedLanguage
    : DEFAULT_LANGUAGE;

  return (
    <label className="flex items-center justify-between gap-2 px-2 py-1 text-xs">
      <span className="text-muted-foreground">{t("settings.language")}</span>
      <select
        className="h-7 w-24 rounded-md border border-sidebar-border bg-sidebar px-1.5 text-xs text-sidebar-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring"
        value={current}
        onChange={(event) => {
          const next = event.target.value;
          if (isSupportedLanguage(next)) {
            void setLanguage(next);
          }
        }}
      >
        {SUPPORTED_LANGUAGES.map((language) => (
          <option key={language} value={language}>
            {t(`settings.languageOptions.${language}`)}
          </option>
        ))}
      </select>
    </label>
  );
}

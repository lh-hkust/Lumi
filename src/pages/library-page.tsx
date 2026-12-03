import { useTranslation } from "react-i18next";

export function LibraryPage() {
  const { t } = useTranslation();
  return (
    <section className="flex flex-1 flex-col gap-2 p-6">
      <h1 className="text-lg font-medium">{t("pages.library.title")}</h1>
      <p className="text-sm text-muted-foreground">{t("pages.library.description")}</p>
    </section>
  );
}

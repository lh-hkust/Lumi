import type { ReactNode } from "react";
import { Star } from "lucide-react";
import { useTranslation } from "react-i18next";

import { AppButton, type AppButtonSize, type AppButtonVariant } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogClose,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
  AppDialogTrigger,
} from "@/components/app/app-dialog";
import { AppInput } from "@/components/app/app-input";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import { AppSwitch } from "@/components/app/app-switch";
import {
  AppTable,
  AppTableBody,
  AppTableCell,
  AppTableHead,
  AppTableHeader,
  AppTableRow,
} from "@/components/app/app-table";

// Internal design-system demo (#/design): the form matrix of the five App*
// primitives for light/dark visual regression (T 0.6 L4 evidence). Not in
// the sidebar — reached by URL. Copy comes from the pages.design.* keys;
// variant/size identifiers are API names rendered from the consts below.

const BUTTON_VARIANTS: readonly AppButtonVariant[] = [
  "primary",
  "secondary",
  "danger",
  "outline",
  "ghost",
  "link",
];

const BUTTON_SIZES: readonly AppButtonSize[] = ["sm", "md", "lg", "icon"];

const TABLE_ROWS = ["row_douyin", "row_tiktok", "row_wechat"] as const;
const TABLE_CELLS = ["platform", "status", "note"] as const;

function DemoSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="rounded-lg border bg-card p-4 shadow-elevation-1">
      <h2 className="mb-3 text-sm font-semibold">{title}</h2>
      {children}
    </section>
  );
}

/** One matrix cell: the API identifier (mono, muted) above the control. */
function DemoItem({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col items-start gap-1.5">
      <span className="font-mono text-xs text-muted-foreground">{label}</span>
      {children}
    </div>
  );
}

export function DesignPage() {
  const { t } = useTranslation();
  // Options are data with i18n labels — the AppSelect contract pages use.
  const selectOptions: readonly AppSelectOption[] = [
    { value: "sample_a", label: t("pages.design.select.option_a") },
    { value: "sample_b", label: t("pages.design.select.option_b") },
  ];
  return (
    <section className="flex flex-1 flex-col gap-4 p-6">
      <div>
        <h1 className="text-lg font-medium">{t("pages.design.title")}</h1>
        <p className="text-sm text-muted-foreground">{t("pages.design.description")}</p>
      </div>
      <div className="flex flex-col gap-4">
        <DemoSection title={t("pages.design.sections.button")}>
          <div className="flex flex-wrap gap-4">
            {BUTTON_VARIANTS.map((variant) => (
              <DemoItem key={variant} label={variant}>
                <AppButton variant={variant}>{t("pages.design.button.sample")}</AppButton>
              </DemoItem>
            ))}
          </div>
          <div className="mt-4 flex flex-wrap gap-4">
            {BUTTON_SIZES.map((size) => (
              <DemoItem key={size} label={size}>
                {size === "icon" ? (
                  <AppButton size="icon" aria-label={t("pages.design.button.sample")}>
                    <Star />
                  </AppButton>
                ) : (
                  <AppButton size={size}>{t("pages.design.button.sample")}</AppButton>
                )}
              </DemoItem>
            ))}
            <DemoItem label={t("pages.design.button.state_disabled")}>
              <AppButton disabled>{t("pages.design.button.sample")}</AppButton>
            </DemoItem>
          </div>
        </DemoSection>

        <DemoSection title={t("pages.design.sections.input")}>
          <div className="grid gap-4 sm:grid-cols-3">
            <div className="grid gap-1.5">
              <label htmlFor="demo-input-default" className="text-xs text-muted-foreground">
                {t("pages.design.input.state_default")}
              </label>
              <AppInput id="demo-input-default" placeholder={t("pages.design.input.placeholder")} />
            </div>
            <div className="grid gap-1.5">
              <label htmlFor="demo-input-disabled" className="text-xs text-muted-foreground">
                {t("pages.design.input.state_disabled")}
              </label>
              <AppInput
                id="demo-input-disabled"
                disabled
                placeholder={t("pages.design.input.placeholder")}
              />
            </div>
            <div className="grid gap-1.5">
              <label htmlFor="demo-input-invalid" className="text-xs text-muted-foreground">
                {t("pages.design.input.state_invalid")}
              </label>
              <AppInput
                id="demo-input-invalid"
                invalid
                placeholder={t("pages.design.input.placeholder")}
              />
            </div>
          </div>
        </DemoSection>

        <DemoSection title={t("pages.design.sections.switch")}>
          <div className="flex max-w-sm flex-col gap-3">
            <div className="flex items-center justify-between gap-4">
              <label htmlFor="demo-switch-on" className="text-xs text-muted-foreground">
                {t("pages.design.switch.state_on")}
              </label>
              <AppSwitch id="demo-switch-on" defaultChecked />
            </div>
            <div className="flex items-center justify-between gap-4">
              <label htmlFor="demo-switch-off" className="text-xs text-muted-foreground">
                {t("pages.design.switch.state_off")}
              </label>
              <AppSwitch id="demo-switch-off" />
            </div>
            <div className="flex items-center justify-between gap-4">
              <label htmlFor="demo-switch-disabled" className="text-xs text-muted-foreground">
                {t("pages.design.switch.state_disabled")}
              </label>
              <AppSwitch id="demo-switch-disabled" disabled defaultChecked />
            </div>
          </div>
        </DemoSection>

        <DemoSection title={t("pages.design.sections.select")}>
          <div className="grid gap-4 sm:grid-cols-3">
            <div className="grid gap-1.5">
              <label htmlFor="demo-select-default" className="text-xs text-muted-foreground">
                {t("pages.design.select.state_default")}
              </label>
              <AppSelect id="demo-select-default" options={selectOptions} />
            </div>
            <div className="grid gap-1.5">
              <label htmlFor="demo-select-disabled" className="text-xs text-muted-foreground">
                {t("pages.design.select.state_disabled")}
              </label>
              <AppSelect id="demo-select-disabled" options={selectOptions} disabled />
            </div>
            <div className="grid gap-1.5">
              <label htmlFor="demo-select-invalid" className="text-xs text-muted-foreground">
                {t("pages.design.select.state_invalid")}
              </label>
              <AppSelect id="demo-select-invalid" options={selectOptions} invalid />
            </div>
          </div>
        </DemoSection>

        <DemoSection title={t("pages.design.sections.dialog")}>
          <AppDialog>
            <AppDialogTrigger asChild>
              <AppButton variant="outline">{t("pages.design.dialog.trigger")}</AppButton>
            </AppDialogTrigger>
            <AppDialogContent>
              <AppDialogHeader>
                <AppDialogTitle>{t("pages.design.dialog.title")}</AppDialogTitle>
                <AppDialogDescription>{t("pages.design.dialog.description")}</AppDialogDescription>
              </AppDialogHeader>
              <AppDialogFooter>
                <AppDialogClose asChild>
                  <AppButton variant="ghost">{t("actions.cancel")}</AppButton>
                </AppDialogClose>
                <AppDialogClose asChild>
                  <AppButton variant="primary">{t("pages.design.dialog.confirm")}</AppButton>
                </AppDialogClose>
              </AppDialogFooter>
            </AppDialogContent>
          </AppDialog>
        </DemoSection>

        <DemoSection title={t("pages.design.sections.table")}>
          <AppTable>
            <AppTableHeader>
              <AppTableRow>
                <AppTableHead>{t("pages.design.table.column_platform")}</AppTableHead>
                <AppTableHead>{t("pages.design.table.column_status")}</AppTableHead>
                <AppTableHead>{t("pages.design.table.column_note")}</AppTableHead>
              </AppTableRow>
            </AppTableHeader>
            <AppTableBody>
              {TABLE_ROWS.map((rowKey) => (
                <AppTableRow key={rowKey}>
                  {TABLE_CELLS.map((cellKey) => (
                    <AppTableCell key={cellKey}>
                      {t(`pages.design.table.${rowKey}.${cellKey}`)}
                    </AppTableCell>
                  ))}
                </AppTableRow>
              ))}
            </AppTableBody>
          </AppTable>
        </DemoSection>
      </div>
    </section>
  );
}

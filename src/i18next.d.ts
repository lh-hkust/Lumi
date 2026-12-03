// Compile-time key checking for i18next: every t() key must exist in the
// zh-CN resource, which is the canonical key set (parity with en-US is
// additionally enforced by scripts/check-i18n.sh at gate time). The shape
// comes from the JSON itself via resolveJsonModule.
import type zhCN from "./locales/zh-CN.json";

declare module "i18next" {
  interface CustomTypeOptions {
    defaultNS: "translation";
    resources: {
      translation: typeof zhCN;
    };
  }
}

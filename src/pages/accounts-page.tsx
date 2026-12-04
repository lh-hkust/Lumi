import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import {
  listAccounts,
  onAccountStateChanged,
  openLoginWindow,
  type AccountRecord,
} from "@/lib/accounts";

// The accounts page (T 1.9 / FR-AC-01, M1 lightweight form): the douyin
// login entry + the account list with its state. Full account
// management (multi-account, labels, expiry, the paste/cookies.txt
// variants) is Phase 3 — this page is the entry the J4 journey needs.

export function AccountsPage() {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<AccountRecord[]>([]);
  const [windowOpen, setWindowOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    void listAccounts().then(setAccounts);
  }, []);

  useEffect(() => {
    refresh();
    // Login state transitions are events (J4): the flow reports both
    // landings (active) and abandonments (aborted, no ghost account).
    const promise = onAccountStateChanged(() => {
      setWindowOpen(false);
      refresh();
    });
    return () => {
      void promise.then((unlisten) => unlisten());
    };
  }, [refresh]);

  const handleAdd = useCallback(() => {
    setError(null);
    setWindowOpen(true);
    openLoginWindow().catch(() => {
      setWindowOpen(false);
      setError(t("accounts.errors.window_failed"));
    });
  }, [t]);

  return (
    <section className="flex flex-1 flex-col gap-4 p-6">
      <div className="flex items-center justify-between gap-3">
        <h1 className="text-lg font-medium">{t("pages.accounts.title")}</h1>
        <AppButton onClick={handleAdd}>{t("accounts.add_douyin")}</AppButton>
      </div>
      <p className="text-muted-foreground text-sm">{t("accounts.m1_note")}</p>

      {error ? (
        <p className="text-destructive text-sm" role="alert">
          {error}
        </p>
      ) : null}

      {windowOpen ? (
        <p className="text-muted-foreground text-sm">{t("accounts.window_open")}</p>
      ) : null}

      {accounts.length === 0 ? (
        <div className="bg-secondary/40 flex flex-col items-start gap-1.5 rounded-lg border border-dashed p-6">
          <p className="text-sm font-medium">{t("accounts.empty.title")}</p>
          <p className="text-muted-foreground text-sm">{t("accounts.empty.guidance")}</p>
        </div>
      ) : (
        <div className="flex flex-col gap-2">
          {accounts.map((account) => (
            <div
              key={account.account_id}
              className="bg-card text-card-foreground flex items-center justify-between gap-3 rounded-lg border p-3"
            >
              <div className="flex min-w-0 flex-col gap-0.5">
                <p className="truncate text-sm font-medium">{account.label}</p>
                <p className="text-muted-foreground truncate text-xs">{account.platform}</p>
              </div>
              {/* M1's only stored status is `active`; the richer states
                  (expired, validating) arrive with Phase 3's management. */}
              <AppBadge tone="muted">{t("accounts.status.active")}</AppBadge>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

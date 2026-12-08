import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { ErrorBoundary } from "@/components/error-boundary";
import { applyPersistedLanguage } from "@/i18n";
import { applyPersistedTheme } from "@/theme";
import { ThemeProvider } from "@/theme-provider";
import "./index.css";
import { App } from "./App";

// The persisted language and theme are applied before the first render so
// the shell never flashes the default language or theme; when the settings
// store is out of reach (plain browser preview) the defaults stay and
// startup continues.
async function bootstrap(): Promise<void> {
  await applyPersistedLanguage();
  await applyPersistedTheme();
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <ErrorBoundary>
        <ThemeProvider>
          <App />
        </ThemeProvider>
      </ErrorBoundary>
    </StrictMode>,
  );
}

void bootstrap();

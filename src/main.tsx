import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { applyPersistedLanguage } from "@/i18n";
import "./index.css";
import { App } from "./App";

// The persisted language is applied before the first render so the shell
// never flashes the default language; when the settings store is out of
// reach (plain browser preview) the default stays and startup continues.
async function bootstrap(): Promise<void> {
  await applyPersistedLanguage();
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}

void bootstrap();

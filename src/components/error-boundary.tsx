import i18next from "i18next";
import { Component, type ErrorInfo, type ReactNode } from "react";

/**
 * A self-contained class ErrorBoundary — no `react-error-boundary`
 * dependency (offline: install impossible). React 19 unmounts the
 * entire root on an uncaught render error; this boundary shrinks the
 * blast radius to the subtree it wraps. Used as a root guard in
 * `main.tsx` and a content-area guard in `app-layout.tsx`.
 */
interface ErrorBoundaryProps {
  /** Optional fallback renderer; defaults to a minimal error card. */
  fallback?: (error: Error, reset: () => void) => ReactNode;
  children: ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  override state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  override componentDidCatch(error: Error, info: ErrorInfo): void {
    // Log to the console — the Tauri event/log channel is a later step.
    console.error("[ErrorBoundary] render error:", error, info.componentStack);
  }

  reset = (): void => {
    this.setState({ error: null });
  };

  override render(): ReactNode {
    const { error } = this.state;
    if (error === null) return this.props.children;
    if (this.props.fallback) return this.props.fallback(error, this.reset);
    // Hardcoded fallbacks: if i18next itself is the crash cause (init
    // failure), calling `i18next.t()` here would throw again and leave
    // the boundary with no UI at all. Each call is guarded.
    let loadFailedText = "Something went wrong";
    let retryText = "Retry";
    try {
      loadFailedText = i18next.t("library.browse.load_failed") || loadFailedText;
      retryText = i18next.t("library.browse.retry") || retryText;
    } catch {
      // i18next not yet initialised — the hardcoded fallbacks stand.
    }
    return (
      <div className="text-destructive flex min-h-[120px] flex-col items-start gap-2 p-6">
        <p className="text-sm font-medium">{loadFailedText}</p>
        <p className="text-muted-foreground text-xs">{error.message}</p>
        <button
          type="button"
          onClick={this.reset}
          className="bg-secondary text-secondary-foreground mt-1 rounded-md border px-3 py-1 text-xs"
        >
          {retryText}
        </button>
      </div>
    );
  }
}

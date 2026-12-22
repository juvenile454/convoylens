import { Component, type ErrorInfo, type ReactNode } from "react";

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  constructor(props: ErrorBoundaryProps) {
    super(props);
    this.state = { error: null };
  }

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("ConvoyLens UI render error:", error, info.componentStack);
  }

  render() {
    if (this.state.error) {
      return (
        <div
          role="alert"
          className="flex h-full flex-col items-center justify-center gap-3 bg-[var(--bg-app)] p-6 text-center text-[var(--text-1)]"
        >
          <h1 className="text-[length:var(--font-title)] font-semibold">Something went wrong in the UI</h1>
          <p className="max-w-md font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
            {this.state.error.message || "Unexpected render error"}
          </p>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => this.setState({ error: null })}
              className="rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 py-1.5 text-[length:var(--font-meta)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
            >
              Reset View
            </button>
            <button
              type="button"
              onClick={() => window.location.reload()}
              className="rounded border border-[var(--border-control)] bg-[var(--bg-panel)] px-3 py-1.5 text-[length:var(--font-meta)] text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            >
              Reload App
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

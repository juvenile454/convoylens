import { AlertTriangle, FolderSearch, Inbox, RefreshCw } from "lucide-react";
import type { ViewEmptyDecision } from "../lib/emptyState";

interface EmptyStatePanelProps {
  decision: ViewEmptyDecision;
  /** True when rendered inline as a banner (e.g. above valid fixed Analytics history). */
  compact?: boolean;
  onCheckSources?: () => void;
  onScanAgain?: () => void;
  onShowAllTime?: () => void;
  onClearFilters?: () => void;
}

/**
 * Shared empty & first-run panel / banner driven strictly by resolveViewEmptyState().
 * Prevents 0/0 tiles, fake filters, empty charts, and competing "Show all sessions" resets.
 */
export function EmptyStatePanel({
  decision,
  compact = false,
  onCheckSources,
  onScanAgain,
  onShowAllTime,
  onClearFilters,
}: EmptyStatePanelProps) {
  if (decision.kind === "no-stores" || decision.kind === "no-sessions") {
    return (
      <div className="flex flex-1 flex-col items-center justify-center p-6 text-center">
        <div className="flex max-w-md flex-col items-center gap-3 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] px-6 py-7">
          {decision.kind === "no-stores" ? (
            <FolderSearch className="h-8 w-8 text-[var(--text-3)]" aria-hidden="true" />
          ) : (
            <Inbox className="h-8 w-8 text-[var(--text-3)]" aria-hidden="true" />
          )}
          <h1 className="text-[length:var(--font-title)] font-semibold text-[var(--text-1)]">
            {decision.title}
          </h1>
          {decision.detail && (
            <p className="text-[length:var(--font-table)] text-[var(--text-2)]">{decision.detail}</p>
          )}
          <div className="mt-2 flex flex-wrap items-center justify-center gap-2">
            {onCheckSources && (
              <button
                type="button"
                onClick={onCheckSources}
                className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-3.5 py-1.5 text-[length:var(--font-table)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
              >
                Check sources
              </button>
            )}
            {onScanAgain && (
              <button
                type="button"
                onClick={onScanAgain}
                className="flex min-h-[30px] items-center gap-1.5 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3.5 py-1.5 text-[length:var(--font-table)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
              >
                <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Scan again</span>
              </button>
            )}
          </div>
        </div>
      </div>
    );
  }

  if (decision.kind === "outside-period") {
    const n = decision.outsidePeriodHits;
    const actionLabel =
      n === 1 ? "Show 1 match from all time" : `Show ${n} matches from all time`;

    if (compact) {
      return (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] px-4 py-2.5 text-[length:var(--font-table)] text-[var(--text-2)]"
        >
          <span>
            <strong className="font-medium text-[var(--text-1)]">{decision.title}.</strong>{" "}
            {decision.detail}
          </span>
          <div className="flex flex-wrap items-center gap-2">
            {onShowAllTime && (
              <button
                type="button"
                onClick={onShowAllTime}
                className="min-h-[28px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-2.5 py-1 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
              >
                {actionLabel}
              </button>
            )}
            {decision.hasAttributeFilters && onClearFilters && (
              <button
                type="button"
                onClick={onClearFilters}
                className="min-h-[28px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 py-1 text-[length:var(--font-meta)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:text-[var(--text-1)]"
              >
                Clear filters
              </button>
            )}
          </div>
        </div>
      );
    }

    return (
      <div className="flex flex-col items-center justify-center gap-2.5 px-6 py-12 text-center">
        <p className="text-[length:var(--font-heading)] font-medium text-[var(--text-1)]">
          {decision.title}
        </p>
        {decision.detail && (
          <p className="max-w-md text-[length:var(--font-table)] text-[var(--text-3)]">
            {decision.detail}
          </p>
        )}
        <div className="mt-1 flex flex-wrap items-center justify-center gap-2">
          {onShowAllTime && (
            <button
              type="button"
              onClick={onShowAllTime}
              className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-3.5 py-1.5 text-[length:var(--font-table)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
            >
              {actionLabel}
            </button>
          )}
          {decision.hasAttributeFilters && onClearFilters && (
            <button
              type="button"
              onClick={onClearFilters}
              className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 py-1.5 text-[length:var(--font-table)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:text-[var(--text-1)]"
            >
              Clear filters
            </button>
          )}
        </div>
      </div>
    );
  }

  if (decision.kind === "no-matches") {
    if (compact) {
      return (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] px-4 py-2.5 text-[length:var(--font-table)] text-[var(--text-2)]"
        >
          <span>{decision.title}.</span>
          <div className="flex flex-wrap items-center gap-2">
            {decision.hasAttributeFilters && onClearFilters && (
              <button
                type="button"
                onClick={onClearFilters}
                className="min-h-[28px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 py-1 text-[length:var(--font-meta)] text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
              >
                Clear filters
              </button>
            )}
            {decision.canExpandToAllTime && onShowAllTime && (
              <button
                type="button"
                onClick={onShowAllTime}
                className="min-h-[28px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 py-1 text-[length:var(--font-meta)] text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
              >
                Show all time
              </button>
            )}
          </div>
        </div>
      );
    }

    return (
      <div className="flex flex-col items-center justify-center gap-2.5 px-6 py-12 text-center">
        <p className="text-[length:var(--font-heading)] font-medium text-[var(--text-1)]">
          {decision.title}
        </p>
        {decision.detail && (
          <p className="max-w-md text-[length:var(--font-table)] text-[var(--text-3)]">
            {decision.detail}
          </p>
        )}
        <div className="mt-1 flex flex-wrap items-center justify-center gap-2">
          {decision.hasAttributeFilters && onClearFilters && (
            <button
              type="button"
              onClick={onClearFilters}
              className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-3.5 py-1.5 text-[length:var(--font-table)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
            >
              Clear filters
            </button>
          )}
          {decision.canExpandToAllTime && onShowAllTime && (
            <button
              type="button"
              onClick={onShowAllTime}
              className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 py-1.5 text-[length:var(--font-table)] text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
            >
              Show all time
            </button>
          )}
        </div>
      </div>
    );
  }

  return null;
}

/**
 * Visible stale-data banner shown when a subsequent refresh fails while a
 * previous successful snapshot remains displayed.
 */
export function StaleSnapshotBanner({
  error,
  onRetry,
}: {
  error: string;
  onRetry: () => void;
}) {
  return (
    <div
      role="alert"
      className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--state-warn)]/40 bg-[var(--state-warn-bg)] px-3 py-1.5 text-[length:var(--font-meta)] text-[var(--state-warn)]"
    >
      <span className="flex min-w-0 items-center gap-1.5">
        <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span className="truncate">
          Showing last successful snapshot — latest refresh failed: {error}
        </span>
      </span>
      <button
        type="button"
        onClick={onRetry}
        className="shrink-0 rounded-[var(--radius-sm)] border border-[var(--state-warn)]/60 bg-[var(--bg-app)]/50 px-2 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] hover:bg-[var(--bg-raised)]"
      >
        Retry scan
      </button>
    </div>
  );
}

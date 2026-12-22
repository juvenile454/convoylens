import { formatClock, formatRelative } from "../lib/format";
import type { PricingStatus } from "../lib/types";

interface StatusBarProps {
  collectedAt: number;
  nowSec: number;
  durationMs: number;
  livePaused: boolean;
  pricingStatus: PricingStatus;
  warningCount: number;
  /**
   * Locations and stores that need attention (`totalSourceIssues`, the same count as the
   * Sources toggle hints and the warnings-card hint). Default 0.
   */
  sourceIssueCount?: number;
  syntheticMode: boolean;
  showScanTime?: boolean;
  onOpenPricing: () => void;
  onOpenWarnings: () => void;
  /** Opens Sources at the warnings card, which points to the marked sources (default: warnings). */
  onOpenSourceIssues?: () => void;
}

/**
 * Calm bottom status strip:
 * - No duplicate live toggle (auto-refresh lives exclusively in Topbar).
 * - Snapshot age ticks locally even while paused, without triggering IPC refreshes.
 * - Pricing link navigates to Sources pricing section only — never triggers a network fetch.
 * - Never a bare "0 warnings" while sources have issues. With 0 warnings it shows
 *   "{n} source issue(s)"; with warnings and issues it shows both, each a link into Sources.
 */
export function StatusBar({
  collectedAt,
  nowSec,
  durationMs,
  livePaused,
  pricingStatus,
  warningCount,
  sourceIssueCount = 0,
  syntheticMode,
  showScanTime = true,
  onOpenPricing,
  onOpenWarnings,
  onOpenSourceIssues,
}: StatusBarProps) {
  const ageSec = Math.max(0, Math.floor(nowSec - collectedAt));
  const updatedLabel = ageSec < 5 ? "just now" : `${formatRelative(collectedAt, nowSec)} ago`;

  const pricingLabel =
    pricingStatus.model_count === 0
      ? "Estimates off"
      : pricingStatus.stale
        ? `Prices · ${Math.round(pricingStatus.age_days ?? 0)}d old`
        : null;

  const showWarnings = warningCount > 0 || sourceIssueCount === 0;
  const showIssues = sourceIssueCount > 0;

  return (
    <footer className="flex min-h-[1.75rem] shrink-0 items-center justify-between gap-3 border-t border-[var(--border-subtle)] bg-[var(--bg-panel)] px-3 text-[length:var(--font-meta)] text-[var(--text-3)] select-none">
      <div className="flex min-w-0 flex-1 items-center gap-2">
        <span
          className="font-mono-num shrink-0"
          title={`Last snapshot at ${formatClock(collectedAt)}${livePaused ? " (auto-refresh paused)" : ""}`}
        >
          Updated {updatedLabel}
          {showScanTime ? ` · Scan ${durationMs.toFixed(1)} ms` : ""}
        </span>
        {livePaused && (
          <span className="shrink-0 text-[var(--state-warn)]">· Paused</span>
        )}
        {syntheticMode && (
          <span className="shrink-0 rounded bg-[var(--state-warn-bg)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--state-warn)]">
            SYNTHETIC PREVIEW
          </span>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-3">
        {pricingLabel && (
          <button
            type="button"
            onClick={onOpenPricing}
            title="Open OpenRouter price catalog section in Sources (no network request)"
            className={`min-h-[24px] rounded px-1.5 text-[length:var(--font-meta)] transition-colors hover:underline ${
              pricingStatus.stale
                ? "text-[var(--state-warn)]"
                : "text-[var(--text-3)] hover:text-[var(--text-1)]"
            }`}
          >
            {pricingLabel}
          </button>
        )}

        <div className="flex items-center gap-1" data-testid="statusbar-problems">
          {showWarnings && (
            <button
              type="button"
              onClick={onOpenWarnings}
              title="Open Collection Warnings in Sources"
              className={`font-mono-num min-h-[24px] rounded px-1 hover:underline ${
                warningCount > 0 ? "font-medium text-[var(--state-warn)]" : "text-[var(--text-3)] hover:text-[var(--text-1)]"
              }`}
            >
              {warningCount} {warningCount === 1 ? "warning" : "warnings"}
            </button>
          )}
          {showWarnings && showIssues && <span aria-hidden="true">·</span>}
          {showIssues && (
            <button
              type="button"
              onClick={onOpenSourceIssues ?? onOpenWarnings}
              title="Open Sources: locations or stores that need attention"
              className="font-mono-num min-h-[24px] rounded px-1 font-medium text-[var(--state-warn)] hover:underline"
            >
              {sourceIssueCount} {sourceIssueCount === 1 ? "source issue" : "source issues"}
            </button>
          )}
        </div>
      </div>
    </footer>
  );
}

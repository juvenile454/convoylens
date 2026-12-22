import type { ReactNode } from "react";

interface ViewToolbarProps {
  /** Leading slot: period selector or view title */
  periodSlot?: ReactNode;
  /** Filter toggle and active filter chips */
  filtersSlot?: ReactNode;
  /** View-specific controls: grouping, sort, local search */
  controlsSlot?: ReactNode;
  /** Trailing detail toggle (e.g. Open details / View summary) */
  detailsSlot?: ReactNode;
  ariaLabel?: string;
}

/**
 * Shared responsive view toolbar.
 * Uses relative spacing and minimum 24x24px interactive targets.
 */
export function ViewToolbar({
  periodSlot,
  filtersSlot,
  controlsSlot,
  detailsSlot,
  ariaLabel = "View controls",
}: ViewToolbarProps) {
  return (
    <div
      role="toolbar"
      aria-label={ariaLabel}
      className="flex min-h-[2.5rem] shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-1.5 border-b border-[var(--border-subtle)] bg-[var(--bg-panel)] px-3 py-1.5 select-none"
    >
      <div className="flex min-w-0 flex-auto flex-wrap items-center gap-2">
        {periodSlot}
        {filtersSlot}
      </div>
      {(controlsSlot || detailsSlot) && (
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          {controlsSlot}
          {detailsSlot}
        </div>
      )}
    </div>
  );
}

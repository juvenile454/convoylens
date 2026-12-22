import { SlidersHorizontal, X } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import type { ViewState } from "../lib/types";

interface ActiveFiltersBarProps {
  view: ViewState;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  onUpdateView: (patch: Partial<ViewState>) => void;
  onResetFilters: () => void;
  filtersTriggerRef?: RefObject<HTMLButtonElement | null>;
  /** Maximum inline chips before collapsing extras into "+N filters". */
  maxVisibleChips?: number;
}

export function ActiveFiltersBar({
  view,
  sidebarOpen,
  onToggleSidebar,
  onUpdateView,
  onResetFilters,
  filtersTriggerRef,
  maxVisibleChips = 3,
}: ActiveFiltersBarProps) {
  const [overflowOpen, setOverflowOpen] = useState(false);
  const overflowRef = useRef<HTMLDivElement>(null);

  const chips: { key: string; label: string; onClear: () => void }[] = [];

  if (view.source !== "all") {
    chips.push({
      key: "source",
      label: `Source: ${view.source}`,
      onClear: () => onUpdateView({ source: "all" }),
    });
  }
  if (view.project !== null) {
    chips.push({
      key: "project",
      label: `Project: ${view.project || "Unassigned / Scratch"}`,
      onClear: () => onUpdateView({ project: null }),
    });
  }
  if (view.channel !== null) {
    chips.push({
      key: "channel",
      label: `Channel: ${view.channel}`,
      onClear: () => onUpdateView({ channel: null }),
    });
  }
  if (view.model !== null) {
    chips.push({
      key: "model",
      label: `Model: ${view.model}`,
      onClear: () => onUpdateView({ model: null }),
    });
  }
  if (view.search.trim()) {
    chips.push({
      key: "search",
      label: `Search: "${view.search.trim()}"`,
      onClear: () => onUpdateView({ search: "" }),
    });
  }

  const limit = Math.max(1, maxVisibleChips);
  const visibleChips = chips.slice(0, limit);
  const hiddenChips = chips.slice(limit);

  useEffect(() => {
    if (hiddenChips.length === 0 && overflowOpen) {
      setOverflowOpen(false);
    }
  }, [hiddenChips.length, overflowOpen]);

  useEffect(() => {
    if (!overflowOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (overflowRef.current && !overflowRef.current.contains(e.target as Node)) {
        setOverflowOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setOverflowOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [overflowOpen]);

  if (sidebarOpen && chips.length === 0) return null;

  return (
    <div className="flex flex-wrap items-center gap-1.5 select-none">
      {!sidebarOpen && (
        <button
          ref={filtersTriggerRef}
          type="button"
          onClick={onToggleSidebar}
          className="flex min-h-[28px] items-center gap-1.5 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 text-[length:var(--font-meta)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
        >
          <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
          <span>Filters{chips.length > 0 ? ` (${chips.length})` : ""}</span>
        </button>
      )}

      {visibleChips.map((c) => (
        <span
          key={c.key}
          className="inline-flex min-h-[26px] items-center gap-1 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] pl-2 pr-1 text-[length:var(--font-meta)] text-[var(--text-1)]"
        >
          <span className="max-w-[10rem] truncate" title={c.label}>
            {c.label}
          </span>
          <button
            type="button"
            onClick={c.onClear}
            className="flex h-6 w-6 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            aria-label={`Remove ${c.label}`}
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </span>
      ))}

      {hiddenChips.length > 0 && (
        <div ref={overflowRef} className="relative">
          <button
            type="button"
            onClick={() => setOverflowOpen((v) => !v)}
            aria-haspopup="dialog"
            aria-expanded={overflowOpen}
            className="flex min-h-[26px] items-center rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
          >
            +{hiddenChips.length} {hiddenChips.length === 1 ? "filter" : "filters"}
          </button>
          {overflowOpen && (
            <div
              role="dialog"
              aria-label="Additional active filters"
              className="absolute left-0 top-full z-40 mt-1.5 flex w-64 flex-col gap-1 rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] p-2 shadow-2xl"
            >
              {hiddenChips.map((c) => (
                <div
                  key={c.key}
                  className="flex items-center justify-between gap-2 rounded bg-[var(--bg-raised)] px-2 py-1 text-[length:var(--font-meta)] text-[var(--text-1)]"
                >
                  <span className="truncate" title={c.label}>
                    {c.label}
                  </span>
                  <button
                    type="button"
                    onClick={c.onClear}
                    aria-label={`Remove ${c.label}`}
                    className="flex h-6 w-6 shrink-0 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
                  >
                    <X className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {chips.length >= 1 && (
        <button
          type="button"
          onClick={onResetFilters}
          className="min-h-[26px] rounded px-1.5 text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)] hover:underline"
        >
          Clear filters
        </button>
      )}
    </div>
  );
}

import { Calendar, Check, ChevronDown } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import {
  DEFAULT_CUSTOM_PERIOD_HOURS,
  MAX_CUSTOM_PERIOD_HOURS,
  formatPeriodLabel,
  normalizeCustomHours,
} from "../lib/format";
import type { MainView, Period, ViewState } from "../lib/types";

export interface PeriodSelectorProps {
  view: ViewState;
  activeView: MainView;
  periodCounts: Record<string, number>;
  onUpdateView: (patch: Partial<ViewState>) => void;
  /** Incrementing request token (e.g. from Command Palette "Period: Custom…") to open & focus custom input. */
  customRequestSeq?: number;
  compact?: boolean;
}

export interface CustomHoursValidation {
  valid: boolean;
  value: number | null;
  error: string | null;
}

/**
 * Strict integer validation for custom period hours (1..=8760).
 * Rejects empty, 0, negative, decimals, exponents, and values above 8760.
 */
export function validateCustomHoursDraft(raw: string): CustomHoursValidation {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { valid: false, value: null, error: "Enter a whole number between 1 and 8760." };
  }
  if (!/^\d+$/.test(trimmed)) {
    return { valid: false, value: null, error: "Enter a whole number between 1 and 8760." };
  }
  const num = Number(trimmed);
  if (!Number.isSafeInteger(num) || num < 1 || num > MAX_CUSTOM_PERIOD_HOURS) {
    return { valid: false, value: null, error: "Enter a whole number between 1 and 8760." };
  }
  return { valid: true, value: num, error: null };
}

/**
 * Maps custom hours that match an exact built-in preset (1h, 24h, 7d = 168h)
 * to that preset key for active-state highlighting ONLY, without mutating ViewState.
 */
export function effectiveActivePeriodKey(view: ViewState): Period {
  if (view.period !== "custom") return view.period;
  const h = normalizeCustomHours(view.custom_hours);
  if (h === 1) return "1h";
  if (h === 24) return "24h";
  if (h === 168) return "7d";
  return "custom";
}

interface PeriodOptionRow {
  id: string;
  period: Period;
  label: string;
  count?: number;
  isActive: boolean;
  isCustomSummary?: boolean;
}

/**
 * Builds the chronologically ordered period option list.
 * An active non-preset custom window (e.g. 12h, 48h, 336h) is placed in chronological
 * order between the fixed spans — never after "All time".
 */
export function buildOrderedPeriodOptions(
  view: ViewState,
  periodCounts: Record<string, number>,
): PeriodOptionRow[] {
  const effectiveKey = effectiveActivePeriodKey(view);
  const customHours = normalizeCustomHours(view.custom_hours);
  const showCustomEntry = view.period === "custom" && effectiveKey === "custom";
  const customRow: PeriodOptionRow = {
    id: `custom-${customHours}`,
    period: "custom",
    label: formatPeriodLabel("custom", customHours),
    count: periodCounts["custom"],
    isActive: true,
    isCustomSummary: true,
  };

  const rows: PeriodOptionRow[] = [
    {
      id: "live",
      period: "live",
      label: "Running & open",
      count: periodCounts["live"],
      isActive: effectiveKey === "live",
    },
    {
      id: "1h",
      period: "1h",
      label: "Last hour",
      count: periodCounts["1h"],
      isActive: effectiveKey === "1h",
    },
  ];

  if (showCustomEntry && customHours > 1 && customHours < 24) {
    rows.push(customRow);
  }

  rows.push({
    id: "24h",
    period: "24h",
    label: "Last 24 hours",
    count: periodCounts["24h"],
    isActive: effectiveKey === "24h",
  });

  if (showCustomEntry && customHours > 24 && customHours < 168) {
    rows.push(customRow);
  }

  rows.push({
    id: "7d",
    period: "7d",
    label: "Last 7 days",
    count: periodCounts["7d"],
    isActive: effectiveKey === "7d",
  });

  if (showCustomEntry && customHours > 168) {
    rows.push(customRow);
  }

  rows.push({
    id: "all",
    period: "all",
    label: "All time",
    count: periodCounts["all"],
    isActive: effectiveKey === "all",
  });

  return rows;
}

export function PeriodSelector({
  view,
  activeView,
  periodCounts,
  onUpdateView,
  customRequestSeq = 0,
  compact = false,
}: PeriodSelectorProps) {
  const [open, setOpen] = useState(false);
  const [customEditorOpen, setCustomEditorOpen] = useState(false);
  const committedHours = normalizeCustomHours(view.custom_hours ?? DEFAULT_CUSTOM_PERIOD_HOURS);
  const [draft, setDraft] = useState(() => String(committedHours));
  const [error, setError] = useState<string | null>(null);

  const containerRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const submittingRef = useRef(false);
  const lastHandledReqRef = useRef(customRequestSeq);
  const prevViewRef = useRef<MainView>(activeView);
  const errorId = useId();
  const inputId = useId();

  // Discard draft and close popover when switching top-level views
  useEffect(() => {
    if (prevViewRef.current !== activeView) {
      prevViewRef.current = activeView;
      setOpen(false);
      setCustomEditorOpen(false);
      setDraft(String(committedHours));
      setError(null);
    }
  }, [activeView, committedHours]);

  // Open custom editor on explicit external request (e.g. Command Palette "Period: Custom…")
  useEffect(() => {
    if (customRequestSeq > lastHandledReqRef.current) {
      lastHandledReqRef.current = customRequestSeq;
      submittingRef.current = false;
      setDraft(String(committedHours));
      setError(null);
      setOpen(true);
      setCustomEditorOpen(true);
    }
  }, [customRequestSeq, committedHours]);

  // Focus the mounted custom hours input deterministically without competing timers
  useLayoutEffect(() => {
    if (open && customEditorOpen) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [open, customEditorOpen]);

  // Fit the popover into the actually available window space (large UI scales, short windows):
  // open downwards when it fits, otherwise towards the larger side, and scroll inside it.
  const popoverRef = useRef<HTMLDivElement>(null);
  const [placement, setPlacement] = useState<{ up: boolean; maxHeight: number } | null>(null);
  useLayoutEffect(() => {
    if (!open) {
      setPlacement(null);
      return;
    }
    const fit = () => {
      const trigger = triggerRef.current;
      const pop = popoverRef.current;
      if (!trigger || !pop) return;
      const margin = 8;
      const rect = trigger.getBoundingClientRect();
      const below = Math.max(0, window.innerHeight - rect.bottom - margin * 2);
      const above = Math.max(0, rect.top - margin * 2);
      const needed = pop.scrollHeight;
      const up = needed > below && above > below;
      setPlacement({ up, maxHeight: Math.floor(up ? above : below) });
      if (customEditorOpen) inputRef.current?.scrollIntoView?.({ block: "nearest" });
    };
    fit();
    // Re-measure after the responsive layout settled (the trigger moves when the toolbar reflows
    // on resize/ui_scale changes), not with the pre-reflow geometry of the resize event itself.
    let frame = 0;
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        frame = requestAnimationFrame(fit);
      });
    };
    window.addEventListener("resize", schedule);
    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(schedule) : null;
    ro?.observe(document.documentElement);
    if (triggerRef.current?.parentElement) ro?.observe(triggerRef.current.parentElement);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("resize", schedule);
      ro?.disconnect();
    };
  }, [open, customEditorOpen]);

  // Close on outside click; discards unapplied draft without changing ViewState
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
        setCustomEditorOpen(false);
        setDraft(String(committedHours));
        setError(null);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [open, committedHours]);

  const closeAndReturnFocus = () => {
    setOpen(false);
    setCustomEditorOpen(false);
    setDraft(String(committedHours));
    setError(null);
    triggerRef.current?.focus();
  };

  const openPopover = () => {
    submittingRef.current = false;
    setDraft(String(committedHours));
    setError(null);
    setOpen((prev) => {
      if (prev) setCustomEditorOpen(false);
      return !prev;
    });
  };

  const openCustomEditor = () => {
    submittingRef.current = false;
    setDraft(String(committedHours));
    setError(null);
    setCustomEditorOpen(true);
  };

  const selectPreset = (period: Exclude<Period, "custom">) => {
    // Explicit preset click sets its key and preserves previously confirmed custom_hours
    onUpdateView({ period });
    closeAndReturnFocus();
  };

  const applyCustomDraft = () => {
    if (submittingRef.current) return;
    const result = validateCustomHoursDraft(draft);
    if (!result.valid || result.value === null) {
      setError(result.error);
      inputRef.current?.focus();
      return;
    }
    submittingRef.current = true;
    setError(null);
    onUpdateView({ period: "custom", custom_hours: result.value });
    setOpen(false);
    setCustomEditorOpen(false);
    triggerRef.current?.focus();
  };

  const orderedOptions = buildOrderedPeriodOptions(view, periodCounts);
  const triggerLabel = formatPeriodLabel(view.period, view.custom_hours);

  return (
    <div
      ref={containerRef}
      className="relative inline-flex items-center"
      onKeyDown={(e) => {
        // Escape closes the popover from the trigger as well as from inside it.
        if (open && e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          closeAndReturnFocus();
        }
      }}
    >
      <button
        ref={triggerRef}
        type="button"
        onClick={openPopover}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Period: ${triggerLabel}`}
        title="Select session time window (does not slice token totals inside matching sessions)"
        className={`inline-flex min-h-[28px] min-w-[28px] items-center gap-1.5 rounded-[var(--radius-sm)] border px-2.5 text-[length:var(--font-meta)] font-medium transition-colors ${
          open
            ? "border-[var(--border-control-hi)] bg-[var(--bg-selected)] text-[var(--text-1)]"
            : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
        } ${compact ? "py-0.5" : "py-1"}`}
      >
        <Calendar className="h-3.5 w-3.5 shrink-0 text-[var(--text-3)]" aria-hidden="true" />
        <span className="whitespace-nowrap">{triggerLabel}</span>
        <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--text-3)]" aria-hidden="true" />
      </button>

      {open && (
        <div
          ref={popoverRef}
          role="dialog"
          aria-label="Select period"
          style={placement ? { maxHeight: `${placement.maxHeight}px` } : undefined}
          className={`absolute left-0 z-40 w-[16.5rem] overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] p-1.5 shadow-2xl ${
            placement?.up ? "bottom-full mb-1.5" : "top-full mt-1.5"
          }`}
        >
          <div role="radiogroup" aria-label="Time window presets" className="flex flex-col gap-0.5">
            {orderedOptions.map((opt) => {
              const isLiveHot = opt.period === "live" && (opt.count ?? 0) > 0;
              return (
                <button
                  key={opt.id}
                  type="button"
                  role="radio"
                  aria-checked={opt.isActive}
                  onClick={() => {
                    if (opt.period === "custom") {
                      openCustomEditor();
                    } else {
                      selectPreset(opt.period);
                    }
                  }}
                  className={`flex min-h-[28px] w-full items-center justify-between rounded-[var(--radius-sm)] px-2 py-1 text-left text-[length:var(--font-meta)] transition-colors ${
                    opt.isActive
                      ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                      : "text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
                  }`}
                >
                  <span className="flex min-w-0 items-center gap-1.5">
                    <span className="inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center">
                      {opt.isActive && (
                        <Check className="h-3.5 w-3.5 text-[var(--state-running)]" aria-hidden="true" />
                      )}
                    </span>
                    <span className="truncate">{opt.label}</span>
                  </span>
                  {opt.count !== undefined && (
                    <span
                      className={`font-mono-num ml-2 shrink-0 text-[length:var(--font-meta)] ${
                        isLiveHot
                          ? "text-[var(--state-running)]"
                          : opt.isActive
                            ? "text-[var(--text-1)]"
                            : "text-[var(--text-3)]"
                      }`}
                    >
                      {opt.count}
                    </span>
                  )}
                </button>
              );
            })}
          </div>

          <div className="my-1.5 border-t border-[var(--border-subtle)]" />

          {!customEditorOpen ? (
            <button
              type="button"
              onClick={openCustomEditor}
              className="flex min-h-[28px] w-full items-center justify-between rounded-[var(--radius-sm)] px-2 py-1 text-left text-[length:var(--font-meta)] text-[var(--text-2)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            >
              <span className="pl-5">Custom…</span>
              <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                1–8760 h
              </span>
            </button>
          ) : (
            <div className="flex flex-col gap-2 rounded-[var(--radius-sm)] bg-[var(--bg-raised)] p-2">
              <label
                htmlFor={inputId}
                className="text-[length:var(--font-meta)] font-medium text-[var(--text-1)]"
              >
                Custom window (hours)
              </label>
              <div className="flex items-center gap-1.5">
                <input
                  id={inputId}
                  ref={inputRef}
                  type="text"
                  inputMode="numeric"
                  aria-label="Custom period hours"
                  aria-invalid={error !== null}
                  aria-describedby={error ? errorId : undefined}
                  value={draft}
                  onChange={(e) => {
                    setDraft(e.target.value);
                    if (error) setError(null);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      applyCustomDraft();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      e.stopPropagation();
                      closeAndReturnFocus();
                    }
                  }}
                  placeholder="e.g. 12"
                  className={`font-mono-num h-7 min-w-0 flex-1 rounded-[var(--radius-sm)] border bg-[var(--bg-app)] px-2 text-right text-[length:var(--font-meta)] text-[var(--text-1)] placeholder-[var(--text-3)] ${
                    error ? "border-[var(--state-error)]" : "border-[var(--border-control)]"
                  }`}
                />
                <span className="shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">hours</span>
              </div>
              {error && (
                <p id={errorId} role="alert" className="text-[length:var(--font-meta)] text-[var(--state-error)]">
                  {error}
                </p>
              )}
              <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                Selects sessions updated within the window; running/open sessions stay included.
              </p>
              <div className="flex items-center justify-end gap-1.5">
                <button
                  type="button"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={closeAndReturnFocus}
                  className="min-h-[26px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-panel)] px-2.5 text-[length:var(--font-meta)] text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={applyCustomDraft}
                  className="min-h-[26px] rounded-[var(--radius-sm)] border border-[var(--border-control-hi)] bg-[var(--bg-selected)] px-2.5 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] hover:brightness-110"
                >
                  Apply
                </button>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

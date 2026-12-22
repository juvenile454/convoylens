import { X } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { ActiveFiltersBar } from "../components/ActiveFiltersBar";
import { EmptyStatePanel } from "../components/EmptyStatePanel";
import { PeriodSelector } from "../components/PeriodSelector";
import { ViewToolbar } from "../components/ViewToolbar";
import { coveredWrapperIds } from "../lib/accounting";
import type { ViewEmptyDecision } from "../lib/emptyState";
import {
  DEFAULT_SOURCE_COLORS,
  SOURCE_ORDER,
  formatExact,
  formatPercent,
  formatPeriodLabel,
  formatTokens,
  formatUsd,
} from "../lib/format";
import type { MainView, Session, TreeNode, ViewPayload, ViewState } from "../lib/types";

interface AnalyticsViewProps {
  payload: ViewPayload;
  view: ViewState;
  displayedView?: ViewState;
  emptyDecision?: ViewEmptyDecision;
  activeView?: MainView;
  customPeriodRequestSeq?: number;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  filtersTriggerRef?: React.RefObject<HTMLButtonElement | null>;
  onUpdateView: (patch: Partial<ViewState>) => void;
  onResetFilters: () => void;
  onOpenPricing?: () => void;
  onFilterSource: (source: string) => void;
  onFilterProject: (project: string) => void;
  onFilterModel: (model: string) => void;
}

interface LeaderboardStat {
  tokens: number;
  measurable: number;
  sessions: number;
  cost: number;
  costCount: number;
  /** Wrapper sessions whose tokens/cost are counted via their wrapped session. */
  covered: number;
}

interface LeaderboardResult {
  items: [string, LeaderboardStat][];
  totalGroups: number;
}

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
// Perceptually ordered dark Inferno/Plasma ramp: empty -> indigo -> magenta -> crimson -> orange -> gold.
export const HEAT_LEVELS = [
  "#171e28",
  "#36276e",
  "#7c2d7c",
  "#ca4857",
  "#ef8a35",
  "#f8dc5c",
] as const;

function collectSessions(nodes: TreeNode[]): Session[] {
  const out: Session[] = [];
  const stack = [...nodes];
  while (stack.length) {
    const n = stack.pop()!;
    if (n.kind === "session" && n.row && !n.context) out.push(n.row);
    for (const c of n.children) stack.push(c);
  }
  return out;
}

export function computeDeduplicatedLeaderboard(
  sessions: Session[],
  keyFor: (s: Session) => string | null,
): LeaderboardResult {
  // The leaderboard splits the view total into parts, so the wrapper rule is decided on the
  // whole view: a covered wrapper (e.g. a T3 Code thread whose wrapped Codex/Claude session is
  // in the view) adds no tokens or cost to its group, only its session count.
  const covered = coveredWrapperIds(sessions);
  const grouped = new Map<string, Session[]>();
  for (const s of sessions) {
    const key = keyFor(s);
    if (key === null) continue;
    const list = grouped.get(key);
    if (list) list.push(s);
    else grouped.set(key, [s]);
  }

  const results: [string, LeaderboardStat][] = [];
  for (const [key, members] of grouped.entries()) {
    const byId = new Map<string, Session>(members.map((s) => [s.id, s]));
    const hasTreeCostAncestor = (s: Session): boolean => {
      const seen = new Set<string>([s.id]);
      let cur = s.parent_id;
      while (cur && !seen.has(cur)) {
        seen.add(cur);
        const anc = byId.get(cur);
        if (!anc) break;
        if (
          anc.cost_scope === "tree" &&
          anc.cost_usd !== null &&
          Number.isFinite(anc.cost_usd) &&
          anc.cost_usd >= 0
        ) {
          return true;
        }
        cur = anc.parent_id;
      }
      if (s.root_id && s.root_id !== s.id) {
        const root = byId.get(s.root_id);
        if (
          root &&
          root.cost_scope === "tree" &&
          root.cost_usd !== null &&
          Number.isFinite(root.cost_usd) &&
          root.cost_usd >= 0
        ) {
          return true;
        }
      }
      return false;
    };

    let tokens = 0;
    let measurable = 0;
    let cost = 0;
    let costCount = 0;
    let coveredCount = 0;
    for (const s of members) {
      if (covered.has(s.id)) {
        coveredCount += 1;
        continue;
      }
      if (s.input_tokens !== null && s.output_tokens !== null) {
        measurable += 1;
        tokens += s.input_tokens + s.output_tokens;
      }
      if (
        s.cost_usd !== null &&
        Number.isFinite(s.cost_usd) &&
        s.cost_usd >= 0 &&
        !hasTreeCostAncestor(s)
      ) {
        cost += s.cost_usd;
        costCount += 1;
      }
    }
    results.push([
      key,
      { tokens, measurable, sessions: members.length, cost, costCount, covered: coveredCount },
    ]);
  }

  const sorted = results.sort((a, b) => {
    if ((b[1].measurable > 0) !== (a[1].measurable > 0)) {
      return b[1].measurable > 0 ? 1 : -1;
    }
    return b[1].tokens - a[1].tokens || b[1].sessions - a[1].sessions || a[0].localeCompare(b[0]);
  });

  return {
    items: sorted.slice(0, 8),
    totalGroups: sorted.length,
  };
}

export interface HeatScale {
  minAnchor: number;
  maxVal: number;
}

export interface HeatLegendStep {
  level: number;
  color: string;
  label: string;
}

/**
 * Compute anchored log-scale bounds from the active cells of a heatmap grid.
 */
export function computeHeatScale(grid: readonly (readonly number[])[]): HeatScale {
  const positives: number[] = [];
  for (const row of grid) {
    for (const v of row) {
      if (v > 0 && Number.isFinite(v)) positives.push(v);
    }
  }
  if (positives.length === 0) return { minAnchor: 0, maxVal: 0 };
  positives.sort((a, b) => a - b);
  const p5Idx = Math.floor((positives.length - 1) * 0.05);
  return {
    minAnchor: positives[p5Idx],
    maxVal: positives[positives.length - 1],
  };
}

/** Map a positive cell token value onto 1..5 using anchored logarithmic scaling across the active range. */
export function heatLevel(val: number, scale: HeatScale): number {
  if (val <= 0 || scale.maxVal <= 0) return 0;
  if (scale.maxVal <= scale.minAnchor) return 5;
  if (val <= scale.minAnchor) return 1;
  const lo = Math.log1p(scale.minAnchor);
  const hi = Math.log1p(scale.maxVal);
  const ratio = (Math.log1p(val) - lo) / (hi - lo);
  if (ratio < 0.2) return 1;
  if (ratio < 0.4) return 2;
  if (ratio < 0.6) return 3;
  if (ratio < 0.8) return 4;
  return 5;
}

/**
 * Computes numeric legend steps directly from the exact same HeatScale math as heatLevel().
 * Handles empty (0), uniform (minAnchor === maxVal), and skewed distributions cleanly with zero division-by-zero.
 */
export function computeHeatLegend(scale: HeatScale): HeatLegendStep[] {
  if (scale.maxVal <= 0) {
    return [{ level: 0, color: HEAT_LEVELS[0], label: "No activity" }];
  }
  if (scale.maxVal <= scale.minAnchor) {
    return [
      { level: 0, color: HEAT_LEVELS[0], label: "0" },
      { level: 5, color: HEAT_LEVELS[5], label: formatTokens(scale.maxVal) },
    ];
  }
  const lo = Math.log1p(scale.minAnchor);
  const hi = Math.log1p(scale.maxVal);
  const thresholdAt = (frac: number) => Math.max(1, Math.round(Math.expm1(lo + frac * (hi - lo))));

  return [
    { level: 0, color: HEAT_LEVELS[0], label: "0" },
    { level: 1, color: HEAT_LEVELS[1], label: `≤${formatTokens(thresholdAt(0.2))}` },
    { level: 2, color: HEAT_LEVELS[2], label: `≤${formatTokens(thresholdAt(0.4))}` },
    { level: 3, color: HEAT_LEVELS[3], label: `≤${formatTokens(thresholdAt(0.6))}` },
    { level: 4, color: HEAT_LEVELS[4], label: `≤${formatTokens(thresholdAt(0.8))}` },
    { level: 5, color: HEAT_LEVELS[5], label: formatTokens(scale.maxVal) },
  ];
}

function formatAttributionNote(
  sources: string[],
  singularVerb: string,
  pluralVerb: string,
  suffix: string,
): string {
  const list = sources.join(", ");
  const isOne = sources.length === 1;
  return `${list} ${isOne ? singularVerb : pluralVerb} ${suffix}`;
}

export function AnalyticsView({
  payload,
  view,
  displayedView,
  emptyDecision,
  activeView = "analytics",
  customPeriodRequestSeq = 0,
  sidebarOpen,
  onToggleSidebar,
  filtersTriggerRef,
  onUpdateView,
  onResetFilters,
  onOpenPricing,
  onFilterSource,
  onFilterProject,
  onFilterModel,
}: AnalyticsViewProps) {
  const effectiveDisplayedView = displayedView ?? view;
  const selectedPeriodLabel = formatPeriodLabel(
    effectiveDisplayedView.period,
    effectiveDisplayedView.custom_hours,
  );

  // Only coordinates/dates are stored; displayed values are always derived from the current payload,
  // so a live refresh can never leave a stale number in the detail line.
  const [hoveredCellPos, setHoveredCell] = useState<{ day: number; hour: number } | null>(null);
  const [focusedHeatCell, setFocusedHeatCell] = useState<{ day: number; hour: number }>({
    day: 0,
    hour: 0,
  });
  const heatCellRefs = useRef<(HTMLDivElement | null)[][]>(
    Array.from({ length: 7 }, () => new Array(24).fill(null)),
  );

  const [hoveredDate, setHoveredDay] = useState<string | null>(null);

  const sessions = useMemo(() => collectSessions(payload.tree), [payload.tree]);

  // Consistent source order shared across stack, legend, and detail display
  const dailySources = useMemo(() => {
    const set = new Set<string>();
    for (const pt of payload.daily_series.days) {
      for (const [s, v] of Object.entries(pt.by_source)) {
        if (v > 0) set.add(s);
      }
    }
    return [...set].sort((a, b) => {
      const ia = SOURCE_ORDER.indexOf(a);
      const ib = SOURCE_ORDER.indexOf(b);
      if (ia !== -1 || ib !== -1) {
        return (ia === -1 ? SOURCE_ORDER.length : ia) - (ib === -1 ? SOURCE_ORDER.length : ib);
      }
      return a.localeCompare(b);
    });
  }, [payload.daily_series]);

  const maxDaily = useMemo(() => {
    let max = 0;
    for (const pt of payload.daily_series.days) {
      const sum = Object.values(pt.by_source).reduce((a, b) => a + b, 0);
      if (sum > max) max = sum;
    }
    return max;
  }, [payload.daily_series]);

  const heatScale = useMemo(() => computeHeatScale(payload.heatmap.grid), [payload.heatmap]);

  const hoveredCell = hoveredCellPos
    ? { ...hoveredCellPos, val: payload.heatmap.grid[hoveredCellPos.day]?.[hoveredCellPos.hour] ?? 0 }
    : null;
  const hoveredDay = useMemo(() => {
    if (hoveredDate === null) return null;
    const pt = payload.daily_series.days.find((d) => d.date === hoveredDate);
    if (!pt) return null;
    const bySource: [string, number][] = dailySources
      .map((src): [string, number] => [src, pt.by_source[src] ?? 0])
      .filter(([, v]) => v > 0);
    return { date: pt.date, total: bySource.reduce((acc, [, v]) => acc + v, 0), bySource };
  }, [hoveredDate, payload.daily_series.days, dailySources]);
  const heatLegend = useMemo(() => computeHeatLegend(heatScale), [heatScale]);

  const leaderboards = useMemo(
    () => ({
      sources: computeDeduplicatedLeaderboard(sessions, (s) => s.source),
      models: computeDeduplicatedLeaderboard(sessions, (s) => (s.model ? s.model : null)),
      // Key by raw `s.project ?? ""` so a real repo named "Unassigned / Scratch" never collides.
      projects: computeDeduplicatedLeaderboard(sessions, (s) => s.project ?? ""),
    }),
    [sessions],
  );

  const b = payload.breakdown;
  const hasCacheSplit = b.cache_measurable > 0;
  const hasActiveFilters =
    view.source !== "all" ||
    view.project !== null ||
    view.channel !== null ||
    view.model !== null ||
    view.search.trim().length > 0;

  const compositionItems = useMemo(() => {
    if (b.measurable === 0) return [];
    if (!hasCacheSplit) {
      return [
        { label: "Input", val: b.unclassified_input, color: "#8496ad" },
        { label: "Output", val: b.output, color: "#5fd4b6" },
      ];
    }
    const items = [
      { label: "Fresh input", val: b.fresh_input, color: "#c3d0e0" },
      { label: "Cache read", val: b.cache_read, color: "#53657d" },
      { label: "Cache write", val: b.cache_write, color: "#8496ad" },
    ];
    if (b.unclassified_input > 0) {
      items.push({ label: "Unclassified input", val: b.unclassified_input, color: "#6b7d96" });
    }
    items.push({ label: "Output", val: b.output, color: "#5fd4b6" });
    return items;
  }, [b, hasCacheSplit]);

  const moveHeatFocus = (day: number, hour: number) => {
    const nextDay = Math.max(0, Math.min(6, day));
    const nextHour = Math.max(0, Math.min(23, hour));
    setFocusedHeatCell({ day: nextDay, hour: nextHour });
    setHoveredCell({ day: nextDay, hour: nextHour });
    heatCellRefs.current[nextDay]?.[nextHour]?.focus();
  };

  const handleHeatKeyDown = (e: React.KeyboardEvent, dIdx: number, hIdx: number) => {
    if (e.key === "ArrowRight") {
      e.preventDefault();
      moveHeatFocus(dIdx, hIdx + 1);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      moveHeatFocus(dIdx, hIdx - 1);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      moveHeatFocus(dIdx + 1, hIdx);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      moveHeatFocus(dIdx - 1, hIdx);
    } else if (e.key === "Home") {
      e.preventDefault();
      moveHeatFocus(dIdx, 0);
    } else if (e.key === "End") {
      e.preventDefault();
      moveHeatFocus(dIdx, 23);
    }
  };

  const totalHeatTokens = payload.heatmap.total_tokens;

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-[var(--bg-app)]">
      <ViewToolbar
        ariaLabel="Analytics toolbar"
        periodSlot={
          <PeriodSelector
            view={view}
            activeView={activeView}
            periodCounts={payload.facets.period}
            onUpdateView={onUpdateView}
            customRequestSeq={customPeriodRequestSeq}
          />
        }
        filtersSlot={
          <ActiveFiltersBar
            view={view}
            sidebarOpen={sidebarOpen}
            onToggleSidebar={onToggleSidebar}
            filtersTriggerRef={filtersTriggerRef}
            onUpdateView={onUpdateView}
            onResetFilters={onResetFilters}
          />
        }
      />

      <div className="@container min-h-0 flex-1 overflow-y-auto p-4 @[47.5rem]:p-5">
        <div className="mx-auto flex max-w-6xl flex-col gap-5 pb-4">
          {/* Header */}
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <div>
              <h1 className="text-[length:var(--font-title)] font-semibold text-[var(--text-1)]">
                Analytics
              </h1>
              <p className="mt-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
                KPIs &amp; leaderboards reflect the selected period ({selectedPeriodLabel}); 14-day
                trend and 28-day heatmap always cover their fixed rolling windows (respecting other
                active filters).
              </p>
            </div>
            <span className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--text-2)]">
              Selected · {selectedPeriodLabel}
            </span>
          </div>

          {/* Empty filter notice (preserves valid fixed 14d/28d history underneath) */}
          {emptyDecision &&
          (emptyDecision.kind === "outside-period" || emptyDecision.kind === "no-matches") ? (
            <EmptyStatePanel
              compact
              decision={emptyDecision}
              onShowAllTime={() => onUpdateView({ period: "all" })}
              onClearFilters={onResetFilters}
            />
          ) : payload.filtered_count === 0 &&
            (hasActiveFilters || effectiveDisplayedView.period !== "all") ? (
            <EmptyStatePanel
              compact
              decision={{
                kind: payload.outside_period_hits > 0 ? "outside-period" : "no-matches",
                title:
                  payload.outside_period_hits > 0
                    ? "No sessions in the selected period"
                    : "No sessions match the current filters",
                detail:
                  payload.outside_period_hits > 0
                    ? `${payload.outside_period_hits} ${payload.outside_period_hits === 1 ? "match exists" : "matches exist"} outside the current time window.`
                    : undefined,
                outsidePeriodHits: payload.outside_period_hits,
                hasAttributeFilters: hasActiveFilters,
                canExpandToAllTime:
                  effectiveDisplayedView.period !== "all" &&
                  (payload.outside_period_hits > 0 || (payload.facets.period["all"] ?? 0) > 0),
                staleError: null,
              }}
              onShowAllTime={() => onUpdateView({ period: "all" })}
              onClearFilters={onResetFilters}
            />
          ) : null}

          {/* Top KPI Cards (Selected period scope) */}
          <div className="grid grid-cols-2 gap-3 @[47.5rem]:grid-cols-4">
            <StatCard
              label="Total Tokens"
              scope={`Selected · ${selectedPeriodLabel}`}
              value={formatTokens(b.measurable > 0 ? b.total : null)}
              sub={`${b.measurable} of ${b.count} sessions measured`}
            />
            <StatCard
              label="Cache Efficiency"
              scope={`Selected · ${selectedPeriodLabel}`}
              value={formatPercent(hasCacheSplit ? b.cache_fraction : null, 1)}
              sub={
                hasCacheSplit
                  ? `Read ${formatTokens(b.cache_read)} · Write ${formatTokens(b.cache_write)}`
                  : b.measurable > 0
                    ? "Cache split unavailable"
                    : "No measured sessions"
              }
            />
            <StatCard
              label="Recorded Cost"
              scope={`Selected · ${selectedPeriodLabel}`}
              value={formatUsd(payload.cost_summary.total_usd)}
              sub={`${payload.cost_summary.rows_with_cost} of ${payload.cost_summary.total_rows} rows contribute`}
            />
            <StatCard
              label="OpenRouter Comparison"
              scope={`Selected · ${selectedPeriodLabel}`}
              value={formatUsd(payload.estimated_cost_usd)}
              sub={
                payload.estimated_cost_rows > 0
                  ? `${payload.estimated_cost_rows} ${payload.estimated_cost_rows === 1 ? "session" : "sessions"} matched (estimated)`
                  : payload.pricing_status.model_count > 0
                    ? "No matched model prices in catalog"
                    : "Estimates off · recorded costs unaffected"
              }
              action={
                payload.estimated_cost_rows === 0 && onOpenPricing
                  ? { label: "Open pricing in Sources", onClick: onOpenPricing }
                  : undefined
              }
            />
          </div>

          {/* Daily Stacked Bar Chart (Fixed · 14 days, linear zero baseline, no inflated min-height) */}
          <section className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4">
            <div className="mb-3 flex flex-wrap items-start justify-between gap-2">
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
                    Daily Token Consumption
                  </h2>
                  <span className="rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--text-2)]">
                    Fixed · 14 days
                  </span>
                </div>
                <div className="mt-1 min-h-[20px]">
                  {hoveredDay ? (
                    <p
                      role="status"
                      className="font-mono-num text-[length:var(--font-meta)] text-[var(--state-running)]"
                    >
                      {hoveredDay.date}:{" "}
                      {hoveredDay.total > 0
                        ? `${formatExact(hoveredDay.total)} tokens`
                        : "No recorded activity"}
                      {hoveredDay.bySource.length > 0 &&
                        ` (${hoveredDay.bySource
                          .map(([s, v]) => `${s} ${formatTokens(v)}`)
                          .join(" · ")})`}
                    </p>
                  ) : (
                    <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                      Hover or focus a day bar to inspect exact per-source token totals.
                    </p>
                  )}
                </div>
              </div>

              {/* Source Legend (identical order to stacks and detail) */}
              <div className="flex flex-wrap items-center gap-1.5 text-[length:var(--font-meta)] text-[var(--text-2)]">
                {dailySources.map((src) => {
                  const isSelected = view.source === src;
                  return (
                    <button
                      key={src}
                      type="button"
                      aria-pressed={isSelected}
                      onClick={() => onFilterSource(src)}
                      className={`flex min-h-[24px] items-center gap-1.5 rounded-[var(--radius-sm)] px-1.5 py-0.5 transition-colors ${
                        isSelected
                          ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)] ring-1 ring-[var(--border-control-hi)]"
                          : "hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
                      }`}
                    >
                      <span
                        className="h-2.5 w-2.5 rounded-[2px]"
                        style={{
                          backgroundColor:
                            payload.source_colors[src] ?? DEFAULT_SOURCE_COLORS[src] ?? "#8e9db2",
                        }}
                      />
                      <span>{src}</span>
                    </button>
                  );
                })}
              </div>
            </div>

            {maxDaily === 0 ? (
              <div className="flex h-44 items-center justify-center rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-app)]/50 text-[length:var(--font-table)] text-[var(--text-3)]">
                No measured token consumption recorded in the last 14 days for the active filter.
              </div>
            ) : (
              <div>
                <div className="flex gap-2">
                  {/* Linear Y-axis scale (max, mid, 0) */}
                  <div
                    aria-hidden="true"
                    className="font-mono-num flex h-44 w-12 shrink-0 flex-col justify-between pb-1 pt-2 text-right text-[length:var(--font-axis)] text-[var(--text-3)]"
                  >
                    <span>{formatTokens(maxDaily)}</span>
                    <span>{formatTokens(Math.round(maxDaily / 2))}</span>
                    <span>0</span>
                  </div>

                  <div className="min-w-0 flex-1">
                    <div className="relative h-44">
                      {/* Subtle midpoint guide line: 50% of the bar area (the padding box of the bars below), level with the middle axis label */}
                      <div aria-hidden="true" className="pointer-events-none absolute inset-x-0 bottom-1 top-2">
                        <div className="absolute inset-x-0 top-1/2 border-t border-dashed border-[var(--border-subtle)]" />
                      </div>

                      <div
                        className="relative flex h-44 items-end gap-1.5 border-b border-[var(--border-control)] pb-1 pt-2 @[40rem]:gap-2"
                        onMouseLeave={() => setHoveredDay(null)}
                      >
                        {payload.daily_series.days.map((pt) => {
                          // Sort per-day detail in exact dailySources order
                          const entries: [string, number][] = dailySources
                            .map((src): [string, number] => [src, pt.by_source[src] ?? 0])
                            .filter(([, v]) => v > 0);
                          const sum = entries.reduce((acc, [, v]) => acc + v, 0);
                          const linearPct = sum > 0 ? (sum / maxDaily) * 100 : 0;
                          const isTinyPositive = sum > 0 && linearPct < 2;
                          const isActiveDay = hoveredDate === pt.date;
                          const ariaLabel =
                            sum > 0
                              ? `${pt.date}: ${formatExact(sum)} tokens (${entries.map(([s, v]) => `${s} ${formatTokens(v)}`).join(", ")})`
                              : `${pt.date}: no recorded activity`;

                          return (
                            <div
                              key={pt.date}
                              tabIndex={0}
                              role="img"
                              aria-label={ariaLabel}
                              onMouseEnter={() => setHoveredDay(pt.date)}
                              onFocus={() => setHoveredDay(pt.date)}
                              onBlur={() => setHoveredDay(null)}
                              className={`group flex h-full flex-1 flex-col items-center justify-end rounded-[2px] focus-visible:outline-2 focus-visible:outline-[var(--focus-ring)] ${
                                isActiveDay ? "bg-[var(--bg-raised)]/50" : ""
                              }`}
                            >
                              <div className="relative flex h-full w-full items-end justify-center">
                                {isTinyPositive ? (
                                  /* Separate small-value indicator marker — never inflates bar height to misrepresent scale */
                                  <span
                                    data-testid="tiny-positive-marker"
                                    aria-hidden="true"
                                    className="mb-0.5 h-1.5 w-1.5 rounded-full"
                                    style={{
                                      backgroundColor:
                                        payload.source_colors[entries[0][0]] ??
                                        DEFAULT_SOURCE_COLORS[entries[0][0]] ??
                                        "var(--text-2)",
                                    }}
                                  />
                                ) : sum > 0 ? (
                                  <div
                                    className="flex w-full max-w-[2.375rem] flex-col-reverse overflow-hidden rounded-t-[2px] bg-[var(--bg-raised)] transition-opacity group-hover:opacity-90"
                                    style={{ height: `${linearPct}%` }}
                                  >
                                    {entries.map(([src, v]) => {
                                      const color =
                                        payload.source_colors[src] ??
                                        DEFAULT_SOURCE_COLORS[src] ??
                                        "#8e9db2";
                                      return (
                                        <div
                                          key={src}
                                          style={{
                                            height: `${(v / sum) * 100}%`,
                                            backgroundColor: color,
                                          }}
                                        />
                                      );
                                    })}
                                  </div>
                                ) : null}
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    </div>

                    {/* Adaptive date axis (hides every other label on narrow containers while all 14 bars remain focusable) */}
                    <div className="font-mono-num mt-1.5 flex gap-1.5 text-center text-[length:var(--font-axis)] text-[var(--text-3)] @[40rem]:gap-2">
                      {payload.daily_series.days.map((pt, idx) => (
                        <span
                          key={pt.date}
                          className={`flex-1 truncate ${
                            idx % 2 === 1 ? "hidden @[38.75rem]:inline" : ""
                          }`}
                        >
                          {pt.date.slice(5)}
                        </span>
                      ))}
                    </div>
                  </div>
                </div>
              </div>
            )}

            {payload.daily_series.attributed_sources.length > 0 && (
              <p className="mt-2.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
                Local time ·{" "}
                {formatAttributionNote(
                  payload.daily_series.attributed_sources,
                  "lacks 5-minute buckets and is",
                  "lack 5-minute buckets and are",
                  "attributed to its last updated day.",
                )}
              </p>
            )}
          </section>

          {/* Heatmap (Fixed · 28 days · 1 tabstop roving grid) & Token Composition (Selected period) */}
          <div className="grid grid-cols-1 items-start gap-4 @[53.75rem]:grid-cols-[1fr_20rem]">
            <section className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4">
              <div className="mb-3 flex flex-wrap items-start justify-between gap-2">
                <div>
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
                      Activity Heatmap
                    </h2>
                    <span className="rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--text-2)]">
                      Fixed · 28 days · Local time
                    </span>
                  </div>
                  <div className="mt-1 min-h-[20px]">
                    {hoveredCell ? (
                      <p
                        role="status"
                        className="font-mono-num text-[length:var(--font-meta)] text-[var(--state-running)]"
                      >
                        {WEEKDAYS[hoveredCell.day]} {String(hoveredCell.hour).padStart(2, "0")}
                        :00–{String((hoveredCell.hour + 1) % 24).padStart(2, "0")}:00 ·{" "}
                        {hoveredCell.val > 0
                          ? `${formatExact(hoveredCell.val)} tokens (${formatPercent(
                              totalHeatTokens > 0 ? hoveredCell.val / totalHeatTokens : 0,
                              1,
                            )})`
                          : "No recorded activity"}
                      </p>
                    ) : (
                      <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                        <span className="font-mono-num text-[var(--text-2)]">
                          {payload.heatmap.active_cells}/168
                        </span>{" "}
                        active hour slots ·{" "}
                        <span className="font-mono-num text-[var(--text-2)]">
                          {formatTokens(totalHeatTokens > 0 ? totalHeatTokens : null)}
                        </span>{" "}
                        tokens · Use arrow keys to inspect cells
                      </p>
                    )}
                  </div>
                </div>

                {/* Numeric Log Scale Legend derived directly from computeHeatScale/heatLevel */}
                <div
                  aria-label="Heatmap token scale"
                  className="font-mono-num flex flex-wrap items-center gap-2 text-[length:var(--font-axis)] text-[var(--text-3)] select-none"
                >
                  {heatLegend.map((step) => (
                    <span key={`${step.level}-${step.label}`} className="inline-flex items-center gap-1">
                      <span
                        className="h-3 w-3 rounded-[2px] border border-[var(--border-subtle)]"
                        style={{ backgroundColor: step.color }}
                      />
                      <span>{step.label}</span>
                    </span>
                  ))}
                </div>
              </div>

              {/* Single-tabstop roving grid (Arrow keys navigate all 168 cells, Home/End jump row edges, Tab exits) */}
              <div
                role="grid"
                aria-label="28-day activity heatmap by weekday and hour"
                className="flex flex-col gap-1"
                onMouseLeave={() => setHoveredCell(null)}
              >
                <div
                  aria-hidden="true"
                  className="font-mono-num grid grid-cols-[2.25rem_repeat(24,1fr)] gap-1 text-center text-[length:var(--font-axis)] text-[var(--text-3)]"
                >
                  <span />
                  {Array.from({ length: 24 }, (_, h) => (
                    <span key={h}>{h % 3 === 0 ? String(h).padStart(2, "0") : ""}</span>
                  ))}
                </div>
                {WEEKDAYS.map((day, dIdx) => (
                  <div
                    key={day}
                    role="row"
                    className="grid grid-cols-[2.25rem_repeat(24,1fr)] items-center gap-1"
                  >
                    <span role="rowheader" className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                      {day}
                    </span>
                    {payload.heatmap.grid[dIdx].map((val, hIdx) => {
                      const level = heatLevel(val, heatScale);
                      const isHovered =
                        hoveredCell?.day === dIdx && hoveredCell?.hour === hIdx;
                      const isTabStop =
                        focusedHeatCell.day === dIdx && focusedHeatCell.hour === hIdx;
                      const shareText =
                        val > 0 && totalHeatTokens > 0
                          ? ` (${formatPercent(val / totalHeatTokens, 1)})`
                          : "";
                      const ariaLabel = `${day} ${String(hIdx).padStart(2, "0")}:00 — ${
                        val > 0
                          ? `${formatExact(val)} tokens${shareText}`
                          : "No recorded activity"
                      }`;
                      return (
                        <div
                          key={hIdx}
                          ref={(el) => {
                            heatCellRefs.current[dIdx][hIdx] = el;
                          }}
                          tabIndex={isTabStop ? 0 : -1}
                          role="gridcell"
                          aria-label={ariaLabel}
                          onMouseEnter={() => setHoveredCell({ day: dIdx, hour: hIdx })}
                          onFocus={() => {
                            setFocusedHeatCell({ day: dIdx, hour: hIdx });
                            setHoveredCell({ day: dIdx, hour: hIdx });
                          }}
                          onBlur={() => setHoveredCell(null)}
                          onKeyDown={(e) => handleHeatKeyDown(e, dIdx, hIdx)}
                          className={`h-5 rounded-[2px] transition-transform focus-visible:outline-2 focus-visible:outline-[var(--focus-ring)] ${
                            isHovered ? "ring-1 ring-[var(--text-1)]" : ""
                          }`}
                          style={{
                            backgroundColor: HEAT_LEVELS[level],
                          }}
                        />
                      );
                    })}
                  </div>
                ))}
              </div>

              {payload.heatmap.attributed_sources.length > 0 && (
                <p className="mt-2.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
                  Local time ·{" "}
                  {formatAttributionNote(
                    payload.heatmap.attributed_sources,
                    "lacks 5-minute buckets and is",
                    "lack 5-minute buckets and are",
                    "distributed across session hours from start and update timestamps.",
                  )}
                </p>
              )}
            </section>

            <section className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4">
              <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                <h2 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
                  Token Composition
                </h2>
                <span className="rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
                  Selected · {selectedPeriodLabel}
                </span>
              </div>
              {b.measurable === 0 ? (
                <p className="text-[length:var(--font-table)] text-[var(--text-3)]">
                  No measured token totals in the current filter.
                </p>
              ) : (
                <div className="flex flex-col gap-3">
                  {compositionItems.map((item) => {
                    const denom = Math.max(1, b.total);
                    const pct = (item.val / denom) * 100;
                    return (
                      <div key={item.label}>
                        <div className="mb-1 flex justify-between text-[length:var(--font-table)]">
                          <span className="text-[var(--text-2)]">{item.label}</span>
                          <span className="font-mono-num text-[var(--text-1)]">
                            {formatTokens(item.val)}{" "}
                            <span className="text-[var(--text-3)]">({pct.toFixed(1)}%)</span>
                          </span>
                        </div>
                        <div className="h-2 overflow-hidden rounded-full bg-[var(--bg-raised)]">
                          {item.val > 0 && (
                            <div
                              className="h-full rounded-full"
                              style={{ width: `${Math.max(1, pct)}%`, backgroundColor: item.color }}
                            />
                          )}
                        </div>
                      </div>
                    );
                  })}
                  {!hasCacheSplit && (
                    <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                      Cache read/write split unavailable for sessions in this filter.
                    </p>
                  )}
                </div>
              )}
            </section>
          </div>

          {/* Leaderboards (Selected period, top 8 labeled, no stretched empty cards, full 'sessions' unit) */}
          <div className="grid grid-cols-1 items-start gap-4 @[51.25rem]:grid-cols-3">
            <LeaderboardCard
              title="By Source"
              scope={`Selected · ${selectedPeriodLabel}`}
              result={leaderboards.sources}
              activeKey={view.source === "all" ? null : view.source}
              labelFor={(k) => k}
              colorFor={(k) => payload.source_colors[k] ?? DEFAULT_SOURCE_COLORS[k] ?? "#8e9db2"}
              onPick={onFilterSource}
            />
            <LeaderboardCard
              title="By Model"
              scope={`Selected · ${selectedPeriodLabel}`}
              result={leaderboards.models}
              activeKey={view.model}
              labelFor={(k) => k}
              colorFor={() => "#6b7d96"}
              onPick={onFilterModel}
            />
            <LeaderboardCard
              title="By Project"
              scope={`Selected · ${selectedPeriodLabel}`}
              result={leaderboards.projects}
              activeKey={view.project}
              labelFor={(k) => (k === "" ? "Unassigned / Scratch" : k)}
              countNote={
                sessions.some((s) => (s.project ?? "") === "") ? "incl. Unassigned" : undefined
              }
              colorFor={() => "#6b7d96"}
              onPick={onFilterProject}
            />
          </div>
        </div>
      </div>
    </div>
  );
}

function StatCard({
  label,
  scope,
  value,
  sub,
  action,
}: {
  label: string;
  scope?: string;
  value: string;
  sub: string;
  action?: { label: string; onClick: () => void };
}) {
  return (
    <div className="flex flex-col rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-3.5">
      <div className="flex items-center justify-between gap-1">
        <div className="text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
          {label}
        </div>
      </div>
      <div className="font-mono-num mt-1 text-[length:var(--font-title)] font-semibold text-[var(--text-1)]">
        {value}
      </div>
      <div className="mt-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]" title={scope}>
        {sub}
      </div>
      {action && (
        <button
          type="button"
          onClick={action.onClick}
          className="mt-1.5 self-start text-[length:var(--font-meta)] font-medium text-[var(--text-2)] underline hover:text-[var(--text-1)]"
        >
          {action.label}
        </button>
      )}
    </div>
  );
}

function LeaderboardCard({
  title,
  scope,
  result,
  activeKey,
  labelFor,
  countNote,
  colorFor,
  onPick,
}: {
  title: string;
  scope: string;
  result: LeaderboardResult;
  activeKey: string | null;
  labelFor: (key: string) => string;
  /** Clarifies what the group total counts, e.g. that Unassigned is one of the project groups. */
  countNote?: string;
  colorFor: (key: string) => string;
  onPick: (key: string) => void;
}) {
  const { items, totalGroups } = result;
  const maxTok = Math.max(1, ...items.map(([, s]) => s.tokens));
  const isCapped = totalGroups > items.length;
  const note = countNote ? ` (${countNote})` : "";

  return (
    <section className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4">
      <div className="mb-3 flex items-baseline justify-between gap-2">
        <h3 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">{title}</h3>
        <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]" title={scope}>
          {isCapped ? `Top ${items.length} of ${totalGroups}${note}` : `${items.length} shown${note}`}
        </span>
      </div>

      {items.length === 0 ? (
        <p className="text-[length:var(--font-table)] text-[var(--text-3)]">No data in current filter.</p>
      ) : (
        <div className="flex flex-col gap-2">
          {items.map(([key, stat]) => {
            const isActive = activeKey === key;
            const display = labelFor(key);
            const measured = stat.measurable > 0;
            const sessionUnit = stat.sessions === 1 ? "session" : "sessions";

            return (
              <button
                key={key || "__unassigned__"}
                type="button"
                aria-pressed={isActive}
                onClick={() => onPick(key)}
                className={`group flex flex-col gap-1 rounded-[var(--radius-sm)] p-1.5 text-left transition-colors ${
                  isActive
                    ? "bg-[var(--bg-selected)] ring-1 ring-[var(--border-control-hi)]"
                    : "hover:bg-[var(--bg-hover)]"
                }`}
              >
                <div className="flex items-center justify-between gap-2 text-[length:var(--font-table)]">
                  <span
                    className={`flex min-w-0 items-center gap-1 font-medium ${
                      isActive ? "text-[var(--text-1)]" : "text-[var(--text-1)]"
                    }`}
                  >
                    <span className={`truncate ${key === "" ? "italic" : ""}`}>{display}</span>
                    {isActive && (
                      <X
                        className="h-3 w-3 shrink-0 text-[var(--text-2)]"
                        aria-hidden="true"
                      />
                    )}
                  </span>
                  <span
                    className="font-mono-num shrink-0 text-[var(--text-2)]"
                    title={
                      !measured && stat.covered > 0
                        ? "Wrapper sessions: tokens counted via the wrapped session"
                        : undefined
                    }
                  >
                    {measured ? formatTokens(stat.tokens) : "—"}
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-[var(--bg-raised)]">
                    {measured && stat.tokens > 0 && (
                      <div
                        className="h-full rounded-full"
                        style={{
                          width: `${Math.max(2, Math.round((stat.tokens / maxTok) * 100))}%`,
                          backgroundColor: colorFor(key),
                        }}
                      />
                    )}
                  </div>
                  <span className="font-mono-num shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
                    {stat.sessions} {sessionUnit}
                    {stat.costCount > 0 ? ` · ${formatUsd(stat.cost)}` : ""}
                  </span>
                  <span className="shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)] opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100">
                    {isActive ? "Clear" : "Filter"}
                  </span>
                </div>
              </button>
            );
          })}
        </div>
      )}
    </section>
  );
}

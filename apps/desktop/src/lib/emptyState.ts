import type { ViewPayload, ViewState } from "./types";
import { sanitizeErrorMessage } from "./format";

/** Re-exported: `format.ts` holds the single error sanitizer. */
export { sanitizeErrorMessage };

export type ViewEmptyKind =
  | "loading"
  | "initial-error"
  | "no-stores"
  | "no-sessions"
  | "outside-period"
  | "no-matches"
  | "ready";

export interface ViewEmptyDecision {
  kind: ViewEmptyKind;
  title: string;
  detail?: string;
  /** Number of matches outside the selected period (only > 0 when relevant). */
  outsidePeriodHits: number;
  /** True when at least one attribute/search filter (excluding period) is active. */
  hasAttributeFilters: boolean;
  /** True when switching period to All time would widen the current period. */
  canExpandToAllTime: boolean;
  /** True when a later refresh failed while showing the last good snapshot. */
  staleError: string | null;
}

export function hasActiveAttributeFilters(view: ViewState): boolean {
  return (
    view.source !== "all" ||
    view.project !== null ||
    view.channel !== null ||
    view.model !== null ||
    view.search.trim().length > 0
  );
}

/**
 * Shared empty / error / stale state decision.
 * Strict priority order:
 * 1. Initial load / initial scan failure
 * 2. total_sessions = 0 & no detected source
 * 3. total_sessions = 0 & at least one detected source
 * 4. filtered_count = 0 & outside_period_hits > 0
 * 5. filtered_count = 0 (other filter mismatch)
 * 6. Ready (with optional stale refresh error & optional additional outside-period banner)
 */
export function resolveViewEmptyState(input: {
  payload: ViewPayload | null;
  loadError: string | null;
  view: ViewState;
}): ViewEmptyDecision {
  const { payload, loadError, view } = input;
  const hasAttr = hasActiveAttributeFilters(view);
  const allTimeCount = payload?.facets.period["all"] ?? 0;
  const canAllTime = view.period !== "all" && allTimeCount > 0;
  const cleanError = loadError ? sanitizeErrorMessage(loadError) : null;

  if (!payload) {
    if (cleanError) {
      return {
        kind: "initial-error",
        title: "Unable to load local agent sessions",
        detail: cleanError,
        outsidePeriodHits: 0,
        hasAttributeFilters: hasAttr,
        canExpandToAllTime: false,
        staleError: null,
      };
    }
    return {
      kind: "loading",
      title: "Scanning local agent stores…",
      outsidePeriodHits: 0,
      hasAttributeFilters: hasAttr,
      canExpandToAllTime: false,
      staleError: null,
    };
  }

  const detectedSources = payload.source_health.filter((s) => s.detected).length;
  const hasWarnings = payload.warnings.length > 0;

  if (payload.total_sessions === 0) {
    if (detectedSources === 0) {
      return {
        kind: "no-stores",
        title: hasWarnings
          ? "Check sources — adapter warnings reported"
          : "No local agent stores detected",
        detail: hasWarnings
          ? "No stores were confirmed, and adapter checks reported warnings. Review Sources & Diagnostics before assuming no agents are installed."
          : "ConvoyLens monitors local session stores read-only. Check Sources to see supported locations or scan again after starting a session.",
        outsidePeriodHits: 0,
        hasAttributeFilters: hasAttr,
        canExpandToAllTime: false,
        staleError: cleanError,
      };
    }
    return {
      kind: "no-sessions",
      title: "No sessions collected yet",
      detail: `${detectedSources} local ${detectedSources === 1 ? "source" : "sources"} detected, but no session records were found yet.`,
      outsidePeriodHits: 0,
      hasAttributeFilters: hasAttr,
      canExpandToAllTime: false,
      staleError: cleanError,
    };
  }

  if (payload.filtered_count === 0) {
    if (payload.outside_period_hits > 0) {
      const n = payload.outside_period_hits;
      return {
        kind: "outside-period",
        title: "No sessions in the selected period",
        detail: `${n} ${n === 1 ? "match exists" : "matches exist"} outside the current time window.`,
        outsidePeriodHits: n,
        hasAttributeFilters: hasAttr,
        canExpandToAllTime: view.period !== "all",
        staleError: cleanError,
      };
    }
    return {
      kind: "no-matches",
      title: "No sessions match the current filters",
      detail: hasAttr
        ? "Clear active filters or broaden the time window to see matching sessions."
        : canAllTime
          ? "No sessions were updated in this time window."
          : "No sessions match the current selection.",
      outsidePeriodHits: 0,
      hasAttributeFilters: hasAttr,
      canExpandToAllTime: canAllTime,
      staleError: cleanError,
    };
  }

  return {
    kind: "ready",
    title: "",
    outsidePeriodHits: payload.outside_period_hits,
    hasAttributeFilters: hasAttr,
    canExpandToAllTime: canAllTime,
    staleError: cleanError,
  };
}

/** Suppress an empty timeline during true first-run / zero-session states. */
export function shouldSuppressTimeline(decision: ViewEmptyDecision): boolean {
  return (
    decision.kind === "loading" ||
    decision.kind === "initial-error" ||
    decision.kind === "no-stores" ||
    decision.kind === "no-sessions"
  );
}

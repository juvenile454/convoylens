import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { StatusGlyph } from "../components/StatusGlyph";
import { ViewToolbar } from "../components/ViewToolbar";
import {
  formatAltRange,
  formatModShortcut,
  getShortcutGuide,
  isActionAvailableInView,
  isMacPlatform,
} from "../lib/actions";
import { resolveViewEmptyState, shouldSuppressTimeline } from "../lib/emptyState";
import { displayTitle, formatPeriodLabel, sanitizeErrorMessage } from "../lib/format";
import { effectiveUiScale, rootFontSizePercent, treeRowHeightPx } from "../lib/scale";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { ViewState } from "../lib/types";

const BASE_VIEW: ViewState = {
  search: "",
  period: "24h",
  source: "all",
  project: null,
  model: null,
  channel: null,
  group_by: "source",
};

describe("Foundation: scaling, actions, empty-state resolver, toolbar & glyphs", () => {
  it("clamps rendered ui_scale into [0.75, 1.5] and scales derived row heights monotonically", () => {
    expect(effectiveUiScale(Number.NaN)).toBe(1.0);
    expect(effectiveUiScale(0.5)).toBe(0.75);
    expect(effectiveUiScale(1.0)).toBe(1.0);
    expect(effectiveUiScale(1.8)).toBe(1.5);
    expect(effectiveUiScale(2.0)).toBe(1.5);
    expect(rootFontSizePercent(1.25)).toBe("125%");
    expect(rootFontSizePercent(2.0)).toBe("150%");

    // Compact reduces vertical padding, never collapses below minimum 24px target + border
    expect(treeRowHeightPx(true, 0.75)).toBeGreaterThanOrEqual(26);
    expect(treeRowHeightPx(false, 1.0)).toBeGreaterThan(treeRowHeightPx(true, 1.0));
    expect(treeRowHeightPx(false, 1.5)).toBeGreaterThan(treeRowHeightPx(false, 1.0));
  });

  it("formats OS-specific shortcut labels without mixing Ctrl and Command symbols", () => {
    expect(isMacPlatform({ platform: "MacIntel", userAgent: "Macintosh" })).toBe(true);
    expect(isMacPlatform({ platform: "Linux x86_64", userAgent: "X11; Linux" })).toBe(false);
    expect(formatModShortcut("K", true)).toBe("⌘K");
    expect(formatModShortcut("K", false)).toBe("Ctrl+K");
    expect(formatAltRange(1, 7, true)).toBe("⌥1 … ⌥7");
    expect(formatAltRange(1, 7, false)).toBe("Alt+1 … Alt+7");

    for (const entry of getShortcutGuide(false)) {
      expect(entry.keys).not.toContain("⌘");
    }
    for (const entry of getShortcutGuide(true)) {
      expect(entry.keys).not.toContain("Ctrl");
    }

    expect(isActionAvailableInView({ views: ["sessions"], available: true }, "sessions")).toBe(true);
    expect(isActionAvailableInView({ views: ["sessions"], available: true }, "sources")).toBe(false);
    expect(isActionAvailableInView({ views: "all", available: false }, "sessions")).toBe(false);
  });

  it("resolves first-run empty, detected-empty, initial error, outside-period, and no-matches in strict order", () => {
    const base = buildSyntheticPreviewPayload();

    const loading = resolveViewEmptyState({ payload: null, loadError: null, view: BASE_VIEW });
    expect(loading.kind).toBe("loading");
    expect(shouldSuppressTimeline(loading)).toBe(true);

    const initErr = resolveViewEmptyState({
      payload: null,
      loadError: "store locked",
      view: BASE_VIEW,
    });
    expect(initErr.kind).toBe("initial-error");
    expect(shouldSuppressTimeline(initErr)).toBe(true);

    // First run: 0 sessions & 0 detected sources
    const noStores = resolveViewEmptyState({
      payload: {
        ...base,
        total_sessions: 0,
        filtered_count: 0,
        source_health: base.source_health.map((s) => ({ ...s, detected: false, sessions: 0 })),
        warnings: [],
      },
      loadError: null,
      view: BASE_VIEW,
    });
    expect(noStores.kind).toBe("no-stores");
    expect(noStores.title).toBe("No local agent stores detected");
    expect(shouldSuppressTimeline(noStores)).toBe(true);

    // First run with warnings: cautions before claiming nothing is installed
    const noStoresWarn = resolveViewEmptyState({
      payload: {
        ...base,
        total_sessions: 0,
        filtered_count: 0,
        source_health: base.source_health.map((s) => ({ ...s, detected: false, sessions: 0 })),
        warnings: ["permission denied"],
      },
      loadError: null,
      view: BASE_VIEW,
    });
    expect(noStoresWarn.kind).toBe("no-stores");
    expect(noStoresWarn.detail).toMatch(/warnings/i);

    // Detected but empty: 0 sessions & >=1 detected source
    const noSessions = resolveViewEmptyState({
      payload: { ...base, total_sessions: 0, filtered_count: 0 },
      loadError: null,
      view: BASE_VIEW,
    });
    expect(noSessions.kind).toBe("no-sessions");
    expect(noSessions.title).toBe("No sessions collected yet");
    expect(shouldSuppressTimeline(noSessions)).toBe(true);

    // Outside period: 0 filtered hits, matches exist outside selected period
    const outside = resolveViewEmptyState({
      payload: { ...base, filtered_count: 0, outside_period_hits: 3 },
      loadError: null,
      view: BASE_VIEW,
    });
    expect(outside.kind).toBe("outside-period");
    expect(outside.outsidePeriodHits).toBe(3);
    expect(shouldSuppressTimeline(outside)).toBe(false);

    // No matches: 0 filtered hits, 0 outside period hits
    const noMatches = resolveViewEmptyState({
      payload: { ...base, filtered_count: 0, outside_period_hits: 0 },
      loadError: null,
      view: { ...BASE_VIEW, period: "all", source: "Codex" },
    });
    expect(noMatches.kind).toBe("no-matches");
    expect(noMatches.hasAttributeFilters).toBe(true);
    expect(noMatches.canExpandToAllTime).toBe(false);
  });

  it("renders ViewToolbar slots and accessible StatusGlyph states", () => {
    render(
      <ViewToolbar
        ariaLabel="Sessions toolbar"
        periodSlot={<button type="button">Last 24 hours</button>}
        filtersSlot={<button type="button">Filters</button>}
        controlsSlot={<button type="button">Group: Source</button>}
        detailsSlot={<button type="button">Open details</button>}
      />,
    );
    const tb = screen.getByRole("toolbar", { name: "Sessions toolbar" });
    expect(tb).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Last 24 hours" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Open details" })).toBeInTheDocument();

    const { rerender } = render(<StatusGlyph status="unknown" />);
    const unknownSvg = screen.getByLabelText("Unknown");
    expect(unknownSvg.querySelector("circle")?.getAttribute("stroke")).toBe("var(--text-3)");
    rerender(<StatusGlyph status="active" />);
    expect(screen.getByLabelText("Running")).toBeInTheDocument();
  });

  it("formats periods concretely and honors showTaskLabels in displayTitle fallback", () => {
    expect(formatPeriodLabel("live")).toBe("Running & open");
    expect(formatPeriodLabel("1h")).toBe("Last hour");
    expect(formatPeriodLabel("24h")).toBe("Last 24 hours");
    expect(formatPeriodLabel("7d")).toBe("Last 7 days");
    expect(formatPeriodLabel("custom", 12)).toBe("Last 12 hours");
    expect(formatPeriodLabel("custom", 1)).toBe("Last 1 hour");
    expect(formatPeriodLabel("all")).toBe("All time");

    expect(
      displayTitle(null, null, "SECRET_TASK_LABEL", "claude-code:default:sess-1", {
        showTaskLabels: true,
      }),
    ).toBe("SECRET_TASK_LABEL");
    expect(
      displayTitle(null, null, "SECRET_TASK_LABEL", "claude-code:default:sess-1", {
        showTaskLabels: false,
      }),
    ).toBe("sess-1");

    expect(sanitizeErrorMessage(new Error("Error: disk busy"))).toBe("disk busy");
  });
});

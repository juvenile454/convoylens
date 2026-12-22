import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { ViewPayload, ViewState } from "../lib/types";
import {
  AnalyticsView,
  HEAT_LEVELS,
  computeHeatLegend,
  computeHeatScale,
  heatLevel,
} from "../views/AnalyticsView";

const DEFAULT_VIEW: ViewState = {
  search: "",
  period: "custom",
  custom_hours: 12,
  source: "all",
  project: null,
  model: null,
  channel: null,
  group_by: "source",
};

describe("AnalyticsView: scaling, linear baseline, roving heatmap grid, and leaderboards", () => {
  it("spreads large multi-million token grids across all 5 active levels and produces matching numeric legend", () => {
    const values = [
      5_000_000, 8_000_000, 12_000_000, 18_000_000, 25_000_000, 35_000_000, 48_000_000,
      65_000_000, 90_000_000, 130_000_000, 200_000_000, 300_000_000,
    ];
    const grid = [values, [0, 0, 0]];
    const scale = computeHeatScale(grid);

    expect(heatLevel(0, scale)).toBe(0);
    const activeLevels = new Set(values.map((v) => heatLevel(v, scale)));
    expect(activeLevels).toEqual(new Set([1, 2, 3, 4, 5]));
    expect(HEAT_LEVELS).toHaveLength(6);

    const legend = computeHeatLegend(scale);
    expect(legend).toHaveLength(6);
    expect(legend[0].label).toBe("0");
    expect(legend[5].label).toBe("300.00M");
  });

  it("resists a single tiny outlier and handles empty/uniform grids cleanly without division by zero", () => {
    const typical = Array.from({ length: 24 }, (_, i) => 10_000_000 * (i + 1));
    const grid = [[500, ...typical]];
    const scale = computeHeatScale(grid);
    expect(heatLevel(500, scale)).toBe(1);
    expect(heatLevel(typical[typical.length - 1], scale)).toBe(5);

    const empty = computeHeatScale([[0, 0]]);
    expect(heatLevel(0, empty)).toBe(0);
    expect(computeHeatLegend(empty)).toEqual([
      { level: 0, color: HEAT_LEVELS[0], label: "No activity" },
    ]);

    const uniform = computeHeatScale([[0, 42_000, 42_000]]);
    expect(heatLevel(0, uniform)).toBe(0);
    expect(heatLevel(42_000, uniform)).toBe(5);
    expect(computeHeatLegend(uniform).map((s) => s.label)).toEqual(["0", "42K"]);
  });

  it("uses exactly 1 tabstop in the 168-cell heatmap with Arrow/Home/End navigation and shows explicit scope badges + linear daily scale", () => {
    const base = buildSyntheticPreviewPayload();
    const days = base.daily_series.days.map((d, i) => {
      const by_source: Record<string, number> =
        i === 0
          ? { Hermes: 100 }
          : i === base.daily_series.days.length - 1
            ? { Hermes: 5_000_000, Codex: 2_000_000 }
            : {};
      return { ...d, by_source };
    });
    const payload: ViewPayload = {
      ...base,
      estimated_cost_usd: null,
      estimated_cost_rows: 0,
      pricing_status: { model_count: 0, age_days: null, stale: false },
      daily_series: { ...base.daily_series, days },
    };
    const onOpenPricing = vi.fn();

    render(
      <AnalyticsView
        payload={payload}
        view={DEFAULT_VIEW}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onOpenPricing={onOpenPricing}
        onFilterSource={vi.fn()}
        onFilterProject={vi.fn()}
        onFilterModel={vi.fn()}
      />,
    );

    // Explicit window distinction badges
    expect(screen.getAllByText("Selected · Last 12 hours").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("Fixed · 14 days")).toBeInTheDocument();
    expect(screen.getByText("Fixed · 28 days · Local time")).toBeInTheDocument();

    // Linear scale labels (max 7.00M, mid 3.50M, 0) & tiny positive marker without inflated bar
    expect(screen.getByText("7.00M")).toBeInTheDocument();
    expect(screen.getByText("3.50M")).toBeInTheDocument();
    expect(screen.getByTestId("tiny-positive-marker")).toBeInTheDocument();

    // Missing price comparison links to Sources pricing section (never direct network call)
    fireEvent.click(screen.getByRole("button", { name: "Open pricing in Sources" }));
    expect(onOpenPricing).toHaveBeenCalledTimes(1);

    // Leaderboards show full unit ("session" / "sessions"), NEVER "48s"
    expect(screen.getAllByText(/\d+ sessions?/).length).toBeGreaterThanOrEqual(1);

    // Heatmap grid: 168 gridcells, EXACTLY ONE tabIndex=0 at any time
    const cells = screen.getAllByRole("gridcell");
    expect(cells).toHaveLength(168);
    expect(cells.filter((c) => c.getAttribute("tabindex") === "0")).toHaveLength(1);
    expect(cells[0]).toHaveAttribute("tabindex", "0");

    // ArrowRight moves focus to (Mon 01:00), End jumps to (Mon 23:00), ArrowDown moves to (Tue 23:00), Home jumps to (Tue 00:00)
    cells[0].focus();
    fireEvent.keyDown(cells[0], { key: "ArrowRight" });
    expect(document.activeElement).toBe(cells[1]);
    expect(cells[1]).toHaveAttribute("tabindex", "0");
    expect(cells.filter((c) => c.getAttribute("tabindex") === "0")).toHaveLength(1);

    fireEvent.keyDown(cells[1], { key: "End" });
    expect(document.activeElement).toBe(cells[23]);

    fireEvent.keyDown(cells[23], { key: "ArrowDown" });
    expect(document.activeElement).toBe(cells[24 + 23]);

    fireEvent.keyDown(cells[24 + 23], { key: "Home" });
    expect(document.activeElement).toBe(cells[24]);
  });
});

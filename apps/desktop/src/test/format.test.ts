import { describe, expect, it } from "vitest";
import {
  displayTitle,
  formatBurnRate,
  formatContext,
  formatDuration,
  formatPercent,
  formatCatalogAge,
  formatRelative,
  formatTokens,
  formatUsd,
} from "../lib/format";

describe("format helpers", () => {
  it("keeps missing values as em-dash and formats token scales", () => {
    expect(formatTokens(null)).toBe("—");
    expect(formatTokens(Number.NaN)).toBe("—");
    expect(formatTokens(Number.POSITIVE_INFINITY)).toBe("—");
    expect(formatTokens(-10)).toBe("—");
    expect(formatTokens(850)).toBe("850");
    expect(formatTokens(1_500)).toBe("1.5K");
    expect(formatTokens(42_000)).toBe("42K");
    expect(formatTokens(2_340_000)).toBe("2.34M");
  });

  it("formats USD (including negative & non-finite guards), burn rate, percentages, relative times, and durations cleanly", () => {
    expect(formatUsd(null)).toBe("—");
    expect(formatUsd(Number.NaN)).toBe("—");
    expect(formatUsd(Number.POSITIVE_INFINITY)).toBe("—");
    expect(formatUsd(0.0042)).toBe("$0.0042");
    expect(formatUsd(1.5)).toBe("$1.50");
    expect(formatUsd(-0.0042)).toBe("—");
    expect(formatUsd(-1.5)).toBe("—");
    expect(formatBurnRate(null)).toBe("—");
    expect(formatBurnRate(Number.NaN)).toBe("—");
    expect(formatBurnRate(-5)).toBe("—");
    expect(formatBurnRate(0)).toBe("—");
    expect(formatBurnRate(1_500)).toBe("1.5K/min");
    expect(formatPercent(0.752, 1)).toBe("75.2%");
    // Right after a refresh the age is about zero, even slightly negative.
    expect(formatCatalogAge(-0.00002)).toBe("just now");
    expect(formatCatalogAge(0.03)).toBe("just now");
    expect(formatCatalogAge(1 / 24)).toBe("1 hour ago");
    expect(formatCatalogAge(0.99)).toBe("23 hours ago");
    expect(formatCatalogAge(1)).toBe("1 day ago");
    expect(formatCatalogAge(2.9)).toBe("2 days ago");
    expect(formatRelative(1000, 1045)).toBe("45s");
    expect(formatRelative(1000, 4600)).toBe("1h");
    expect(formatDuration(1000, 4900)).toBe("1h 5m");
  });

  it("computes context severity thresholds at 80% (warn) and 95% (error)", () => {
    expect(formatContext(null, 200_000).label).toBe("—");
    expect(formatContext(100_000, 200_000)).toMatchObject({ label: "50%", severity: "normal" });
    expect(formatContext(165_000, 200_000)).toMatchObject({ label: "83%", severity: "warn" });
    expect(formatContext(192_000, 200_000)).toMatchObject({ label: "96%", severity: "error" });
  });

  it("falls back cleanly for display titles", () => {
    expect(displayTitle("My Title", "Agent", "Task", "id:1")).toBe("My Title");
    expect(displayTitle(null, "Explorer", null, "id:1")).toBe("Explorer");
    expect(displayTitle(null, null, null, "codex:default:abc123")).toBe("abc123");
  });
});

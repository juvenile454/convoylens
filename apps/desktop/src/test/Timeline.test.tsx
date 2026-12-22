import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  Timeline,
  computeTimelineTicks,
  computeTimelineTitleWidth,
} from "../components/Timeline";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { TreeNode } from "../lib/types";

function makeSyntheticNodes(count: number, nowSec: number): TreeNode[] {
  const base = buildSyntheticPreviewPayload();
  const template = base.tree[0].children[0];
  return Array.from({ length: count }, (_, i) => ({
    ...template,
    iid: `syn-tl-${i}`,
    key: `syn-tl-${i}`,
    title: null,
    children: [],
    row: {
      ...template.row!,
      id: `syn-tl-${i}`,
      title: `Synthetic: Timeline Item #${i + 1}`,
      task_label: `TL_MARKER_${i + 1}`,
      started_at: nowSec - 1_800 - i * 20,
      updated_at: nowSec - 60 - i * 10,
      status: i === 0 ? "active" : "ended",
    },
    stats: {
      ...template.stats,
      active: i === 0 ? 1 : 0,
      live: i === 0 ? 1 : 0,
      own_tokens: 1_000,
      subtree_tokens: 2_500,
      earliest: nowSec - 1_800 - i * 20,
      latest: nowSec - 60 - i * 10,
    },
  }));
}

describe("Adaptive Timeline: collision-free ticks, 60-entry cap, empty state & subtree tooltips", () => {
  it("thins axis ticks progressively on narrow widths down to now-only with accessible time span", () => {
    const winStart = 1_765_000_000;
    const windowSecs = 21_600;

    const wide = computeTimelineTicks({ winStart, windowSecs, axisWidthPx: 640, uiScale: 1.0 });
    expect(wide.ticks.length).toBeGreaterThanOrEqual(4);
    expect(wide.rangeAriaLabel).toContain("6h window");

    const medium = computeTimelineTicks({ winStart, windowSecs, axisWidthPx: 180, uiScale: 1.0 });
    expect(medium.ticks.length).toBeLessThan(wide.ticks.length);
    expect(medium.ticks.length).toBeGreaterThanOrEqual(1);

    const tiny = computeTimelineTicks({ winStart, windowSecs, axisWidthPx: 42, uiScale: 1.0 });
    expect(tiny.ticks).toHaveLength(0);
    expect(tiny.rangeAriaLabel).toContain("to now");

    // Verify no adjacent ticks collide in pixel coordinates across all widths
    for (const width of [48, 80, 140, 220, 320, 480, 720]) {
      const { ticks } = computeTimelineTicks({ winStart, windowSecs, axisWidthPx: width, uiScale: 1.0 });
      for (let i = 1; i < ticks.length; i++) {
        const gapPx = ((ticks[i].pct - ticks[i - 1].pct) / 100) * width;
        expect(gapPx, `collision at axis width ${width}px`).toBeGreaterThanOrEqual(52);
      }
    }

    expect(computeTimelineTitleWidth(400, 1.0)).toBeLessThan(computeTimelineTitleWidth(900, 1.0));
  });

  it("caps rendered rows at 60 while reporting total count, and labels tooltips as Subtree tokens", () => {
    const nowSec = 1_765_020_000;
    const nodes = makeSyntheticNodes(65, nowSec);
    const onSelect = vi.fn();
    const onWindowChange = vi.fn();

    const { rerender } = render(
      <Timeline
        tree={nodes}
        nowSec={nowSec}
        windowSecs={21_600}
        open={true}
        mainWidth={720}
        uiScale={1.0}
        showTaskLabels={true}
        onToggleOpen={vi.fn()}
        onWindowChange={onWindowChange}
        selectedIid="syn-tl-0"
        onSelect={onSelect}
        sourceColors={{}}
      />,
    );

    expect(screen.getByText(/showing 60 of 65 sessions \(6h\)/)).toBeInTheDocument();
    const allBtns = screen.getAllByTitle(/Subtree tokens: 2\.5K/);
    expect(allBtns).toHaveLength(60);
    const firstBtn = allBtns[0];
    expect(firstBtn).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(firstBtn);
    expect(onSelect).toHaveBeenCalledWith("syn-tl-0");

    // Window switching 1h / 6h / 24h
    fireEvent.click(screen.getByRole("button", { name: "1h" }));
    expect(onWindowChange).toHaveBeenCalledWith(3_600);
    fireEvent.click(screen.getByRole("button", { name: "24h" }));
    expect(onWindowChange).toHaveBeenCalledWith(86_400);

    // Growing clock keeps rendering without errors
    rerender(
      <Timeline
        tree={nodes}
        nowSec={nowSec + 600}
        windowSecs={3_600}
        open={true}
        mainWidth={720}
        uiScale={1.0}
        showTaskLabels={true}
        onToggleOpen={vi.fn()}
        onWindowChange={onWindowChange}
        selectedIid="syn-tl-0"
        onSelect={onSelect}
        sourceColors={{}}
      />,
    );
    expect(screen.getByText(/\(1h\)/)).toBeInTheDocument();
  });

  it("explains empty windows clearly and honors showTaskLabels=false in tooltips", () => {
    const nowSec = 1_765_020_000;
    const { rerender } = render(
      <Timeline
        tree={[]}
        nowSec={nowSec}
        windowSecs={3_600}
        open={true}
        mainWidth={600}
        onToggleOpen={vi.fn()}
        onWindowChange={vi.fn()}
        selectedIid={null}
        onSelect={vi.fn()}
        sourceColors={{}}
      />,
    );
    expect(screen.getByText("No sessions active within the last 1h window.")).toBeInTheDocument();

    const base = makeSyntheticNodes(1, nowSec);
    base[0].row!.title = null;
    base[0].row!.agent_name = null;
    base[0].row!.task_label = "HIDDEN_TIMELINE_TASK_LABEL";
    rerender(
      <Timeline
        tree={base}
        nowSec={nowSec}
        windowSecs={21_600}
        open={true}
        mainWidth={600}
        showTaskLabels={false}
        onToggleOpen={vi.fn()}
        onWindowChange={vi.fn()}
        selectedIid={null}
        onSelect={vi.fn()}
        sourceColors={{}}
      />,
    );
    expect(screen.queryByText(/HIDDEN_TIMELINE_TASK_LABEL/)).not.toBeInTheDocument();
    expect(document.querySelectorAll('[title*="HIDDEN_TIMELINE_TASK_LABEL"]')).toHaveLength(0);
  });
});
